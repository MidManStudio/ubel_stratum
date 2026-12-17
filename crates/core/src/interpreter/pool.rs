//! The pieces of the thread pool that do not depend on the interpreter: a spawned task as plain
//! data, the slot its result is left in, and the queue the workers take tasks from
//! (docs/ASYNC_SYNC_DESIGN.md, AS3a and AS3b).
//!
//! A worker is a thread that owns an interpreter of its own. Nothing here holds a `Value`, an
//! `Rc` or a reference into the AST, so all of it can be shared between threads.
//!
//! Nothing here blocks on a condition variable of its own. Every wait (a worker with no task, a
//! thread that awaits a task) goes through the pool's `Executor`, and every change that a waiter
//! could be waiting for is announced to it with `Executor::wake`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ast::common::Span;

use super::executor::Executor;
use super::park::Blocking;
use super::cancel::CancelToken;
use super::send::Sent;
use super::value::FunctionId;

/// What a spawned task runs.
#[derive(Debug, Clone)]
pub enum SendFn {
    /// A function or method declared in the program.
    Declared(FunctionId),
    /// An `async { }` block. The block is found again by its place in the source, and the names
    /// it uses from the code around it travel with the task.
    Lambda { span: Span, captured: Vec<String> },
}

/// The handle's reference to the slot of a spawned task. Dropping the last handle of a task that was
/// never awaited tells the slot, which reports a failure of the task that nobody can receive
/// (`TaskSlot::detach`). `into_slot` is the await: it takes the slot and reports nothing.
pub struct SlotRef {
    slot:  Option<Arc<TaskSlot>>,
    /// A clone of a handle's state shares the slot but is not the handle: only the first one detaches.
    owner: bool,
}

impl SlotRef {
    pub fn new(slot: Arc<TaskSlot>) -> SlotRef {
        SlotRef { slot: Some(slot), owner: true }
    }

    /// The slot, for the await that takes the outcome.
    pub fn into_slot(mut self) -> Arc<TaskSlot> {
        self.owner = false;
        self.slot.take().expect("a slot reference holds its slot until it is taken")
    }
}

impl std::ops::Deref for SlotRef {
    type Target = Arc<TaskSlot>;
    fn deref(&self) -> &Arc<TaskSlot> {
        self.slot.as_ref().expect("a slot reference holds its slot until it is taken")
    }
}

impl Clone for SlotRef {
    fn clone(&self) -> SlotRef {
        SlotRef { slot: self.slot.clone(), owner: false }
    }
}

impl std::fmt::Debug for SlotRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SlotRef")
    }
}

impl Drop for SlotRef {
    fn drop(&mut self) {
        if self.owner {
            if let Some(slot) = &self.slot {
                slot.detach();
            }
        }
    }
}

/// What cancels a task (AS6). `token` is the task's own flag, chained to the flag of the scope it was
/// spawned in. `scope` is the token of that scope: a task of a scope that fails or panics raises it, so
/// the tasks beside it stop.
#[derive(Debug, Clone)]
pub struct Control {
    pub token: Arc<CancelToken>,
    pub scope: Option<Arc<CancelToken>>,
}

impl Control {
    /// A task that nothing but its own handle cancels (`Task.spawn`).
    pub fn detached() -> Control {
        Control { token: CancelToken::new(None), scope: None }
    }

    /// A task of the scope whose token is `scope`.
    pub fn in_scope(scope: Arc<CancelToken>) -> Control {
        Control { token: CancelToken::new(Some(scope.clone())), scope: Some(scope) }
    }
}

/// A task that can be handed to another thread: what to run and the values to run it with.
/// `values` holds the receiver (when `has_receiver`), then the `n_args` arguments, then one value
/// for each name in `Lambda::captured`, all copied together.
#[derive(Debug, Clone)]
pub struct SendTask {
    pub func:         SendFn,
    pub has_receiver: bool,
    pub n_args:       usize,
    pub values:       Sent,
    pub control:      Control,
}

/// How a task ended.
#[derive(Debug)]
pub enum Outcome {
    /// It returned a value.
    Done(Sent),
    /// It failed with a value (`fail`, or `?` on a failure).
    Failed(Sent),
    /// It panicked, or could not return what it computed.
    Panicked(String),
    /// It was cancelled and stopped (AS6). Awaiting it raises the cancellation.
    Cancelled,
}

#[derive(Debug)]
enum SlotState {
    /// Waiting for a thread to take it.
    Queued(SendTask),
    Running,
    Done(Outcome),
    /// The outcome was handed to the one that awaited the task.
    Taken,
}

/// Where a spawned task waits to be run and where its outcome is left. Whoever awaits the task
/// either finds it still queued, and runs it there and then, or waits for the thread that took it.
/// The slot never blocks: the waiter parks through the pool's executor until `is_done`.
#[derive(Debug)]
pub struct TaskSlot {
    state:    Mutex<SlotState>,
    control:  Control,
    /// The handle of the task was dropped without an `await` (AS6): a failure of the task is reported.
    detached: AtomicBool,
    /// A failure was reported already.
    reported: AtomicBool,
}

impl TaskSlot {
    pub fn new(task: SendTask) -> Arc<TaskSlot> {
        let control = task.control.clone();
        Arc::new(TaskSlot {
            state:    Mutex::new(SlotState::Queued(task)),
            control,
            detached: AtomicBool::new(false),
            reported: AtomicBool::new(false),
        })
    }

    /// What cancels the task of this slot.
    pub fn control(&self) -> &Control {
        &self.control
    }

    /// The outcome of a task that has ended and whose outcome nobody took: `None` while the task
    /// has not ended and after an awaiter took the outcome (it was delivered there).
    pub fn try_take_outcome(&self) -> Option<Outcome> {
        let mut st = self.state.lock().unwrap();
        match std::mem::replace(&mut *st, SlotState::Taken) {
            SlotState::Done(outcome) => Some(outcome),
            other => {
                *st = other;
                None
            }
        }
    }

    /// Take the task to run it, if no one has yet. Exactly one caller gets it.
    pub fn claim(&self) -> Option<SendTask> {
        let mut st = self.state.lock().unwrap();
        match std::mem::replace(&mut *st, SlotState::Running) {
            SlotState::Queued(task) => Some(task),
            other => {
                *st = other;
                None
            }
        }
    }

    /// Leave the outcome of a task that `claim` returned. The pool announces it to the executor
    /// (`PoolShared::finish`); on its own this does not wake anyone.
    pub fn finish(&self, outcome: Outcome) {
        *self.state.lock().unwrap() = SlotState::Done(outcome);
        self.report_if_detached();
    }

    /// The last handle of the task was dropped without awaiting it. A task that failed or panicked
    /// already is reported now, one that is still running is reported when it ends. A task of a scope
    /// is never reported here: the end of its block raises the failure.
    pub fn detach(&self) {
        self.detached.store(true, Ordering::SeqCst);
        self.report_if_detached();
    }

    fn report_if_detached(&self) {
        if !self.detached.load(Ordering::SeqCst) || self.control.scope.is_some() {
            return;
        }
        let what = {
            let mut st = self.state.lock().unwrap();
            if !matches!(&*st, SlotState::Done(Outcome::Panicked(_) | Outcome::Failed(_))) {
                return;
            }
            if self.reported.swap(true, Ordering::SeqCst) {
                return;
            }
            let SlotState::Done(outcome) = std::mem::replace(&mut *st, SlotState::Taken) else { return; };
            match outcome {
                Outcome::Panicked(msg) => format!("a task panicked and nobody awaited it: {msg}"),
                Outcome::Failed(sent)  => {
                    let shown = sent.decode().pop().map(|v| v.to_string()).unwrap_or_default();
                    format!("a task failed and nobody awaited it: {shown}")
                }
                Outcome::Done(_) | Outcome::Cancelled => return,
            }
        };
        super::detached::report(&what);
    }

    /// Has the task ended? True once its outcome was left, also after it was taken.
    pub fn is_done(&self) -> bool {
        matches!(&*self.state.lock().unwrap(), SlotState::Done(_) | SlotState::Taken)
    }

    /// Take the outcome of a task that has ended. Calling it before `is_done` is true, or a
    /// second time, is a panic outcome and changes nothing.
    pub fn take(&self) -> Outcome {
        let mut st = self.state.lock().unwrap();
        match std::mem::replace(&mut *st, SlotState::Taken) {
            SlotState::Done(outcome) => outcome,
            SlotState::Taken => {
                Outcome::Panicked("the outcome of this task was already taken".to_string())
            }
            other => {
                *st = other;
                Outcome::Panicked("this task has not ended yet".to_string())
            }
        }
    }
}

struct Queue {
    slots:    VecDeque<Arc<TaskSlot>>,
    shutdown: bool,
    /// Tasks on workers that wait for something other than the queue (AS5f).
    blocked: usize,
    /// Extra workers that were asked for and have not started yet.
    extras_pending: usize,
    /// Extra workers that are running.
    extras_live: usize,
    /// The executor said it cannot start a worker: stop asking.
    cannot_grow: bool,
}

/// How far the pool grows when tasks on its workers have to wait (AS5f). The numbers are the ones of
/// tokio's blocking pool: it holds up to 512 threads and lets an idle one end after 10 seconds.
#[derive(Debug, Clone, Copy)]
pub struct PoolLimits {
    /// The most extra workers there are at one time. 0 turns the growing off.
    pub extra_cap: usize,
    /// How long an extra worker with nothing to do waits before it ends.
    pub keep_alive: Duration,
}

impl Default for PoolLimits {
    fn default() -> PoolLimits {
        PoolLimits { extra_cap: 512, keep_alive: Duration::from_secs(10) }
    }
}

/// What a worker does after it asked for its next task.
pub enum Next {
    /// Run this task.
    Task(Arc<TaskSlot>),
    /// The pool is shut down and the queue is empty.
    Stop,
    /// An extra worker that had nothing to do for the whole keep-alive. It is no longer counted.
    Retire,
}

/// Run by a worker just before it starts a task. Only tests set one.
pub type TaskHook = Arc<dyn Fn() + Send + Sync>;

/// The queue the workers take from, the flag that tells them to stop, and the executor that every
/// wait and wake goes through.
pub struct PoolShared {
    exec:  Arc<dyn Executor>,
    queue: Mutex<Queue>,
    limits: PoolLimits,
    pub hook: Option<TaskHook>,
}

impl PoolShared {
    pub fn new(exec: Arc<dyn Executor>, hook: Option<TaskHook>) -> Arc<PoolShared> {
        PoolShared::with_limits(exec, hook, PoolLimits::default())
    }

    pub fn with_limits(exec: Arc<dyn Executor>, hook: Option<TaskHook>, limits: PoolLimits) -> Arc<PoolShared> {
        Arc::new(PoolShared {
            exec,
            queue: Mutex::new(Queue {
                slots: VecDeque::new(),
                shutdown: false,
                blocked: 0,
                extras_pending: 0,
                extras_live: 0,
                cannot_grow: false,
            }),
            limits,
            hook,
        })
    }

    /// Ask the executor for one more worker when the workers able to run have fallen below the number
    /// asked for and a task is waiting for one (AS5f). With `N` workers started and `extras` extra ones,
    /// `N + extras - blocked` can run, so that is fewer than `N` exactly when `blocked > extras`.
    fn grow_if_needed(&self) {
        let ask = {
            let mut q = self.queue.lock().unwrap();
            let extras = q.extras_live + q.extras_pending;
            if q.cannot_grow || q.slots.is_empty() || q.blocked <= extras || extras >= self.limits.extra_cap {
                false
            } else {
                q.extras_pending += 1;
                true
            }
        };
        if ask && !self.exec.start_extra_worker() {
            let mut q = self.queue.lock().unwrap();
            q.extras_pending -= 1;
            q.cannot_grow = true;
        }
    }

    /// An extra worker has started and runs its loop.
    pub fn extra_started(&self) {
        let mut q = self.queue.lock().unwrap();
        q.extras_pending = q.extras_pending.saturating_sub(1);
        q.extras_live += 1;
    }

    /// How many extra workers are running or on their way, for the tests.
    pub fn extra_workers(&self) -> usize {
        let q = self.queue.lock().unwrap();
        q.extras_live + q.extras_pending
    }

    /// How many tasks on workers are waiting for something other than the queue, for the tests.
    pub fn blocked_tasks(&self) -> usize {
        self.queue.lock().unwrap().blocked
    }

    /// The executor this pool waits and wakes through.
    pub fn executor(&self) -> &Arc<dyn Executor> {
        &self.exec
    }

    pub fn submit(&self, slot: Arc<TaskSlot>) {
        self.queue.lock().unwrap().slots.push_back(slot);
        // Every worker able to run may be held by a task that waits: then this one needs another.
        self.grow_if_needed();
        self.exec.wake();
    }

    /// Leave the outcome of a task in its slot, and wake whoever waits for it.
    pub fn finish(&self, slot: &TaskSlot, outcome: Outcome) {
        slot.finish(outcome);
        self.exec.wake();
    }

    /// The next task to run, parking until there is one. `None` once the pool is shut down and the
    /// queue is empty.
    pub fn next(&self) -> Option<Arc<TaskSlot>> {
        match self.next_for(false) {
            Next::Task(slot) => Some(slot),
            Next::Stop | Next::Retire => None,
        }
    }

    /// `next` for a worker that may be an extra one (AS5f). An extra worker that finds nothing for the
    /// whole keep-alive retires; the decision and the count are one step under the queue lock, so a task
    /// queued just then is seen by the pool as one more that needs a worker.
    pub fn next_for(&self, extra: bool) -> Next {
        loop {
            {
                let mut q = self.queue.lock().unwrap();
                if let Some(slot) = q.slots.pop_front() {
                    return Next::Task(slot);
                }
                if q.shutdown {
                    return Next::Stop;
                }
            }
            let ready = || {
                let q = self.queue.lock().unwrap();
                !q.slots.is_empty() || q.shutdown
            };
            if extra {
                if !self.exec.park_until_deadline(&ready, Instant::now() + self.limits.keep_alive) {
                    let mut q = self.queue.lock().unwrap();
                    if q.slots.is_empty() && !q.shutdown {
                        q.extras_live -= 1;
                        return Next::Retire;
                    }
                }
            } else {
                self.exec.park_until(&ready);
            }
        }
    }

    pub fn shut_down(&self) {
        self.queue.lock().unwrap().shutdown = true;
        self.exec.wake();
    }
}

impl Blocking for PoolShared {
    fn begin(&self) {
        self.queue.lock().unwrap().blocked += 1;
        self.grow_if_needed();
    }

    fn end(&self) {
        let mut q = self.queue.lock().unwrap();
        q.blocked = q.blocked.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::executor::{DefaultExecutor, Lend};
    use super::super::send::encode;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// The default executor that counts how often it is asked to park and to wake.
    struct Counting {
        inner: DefaultExecutor,
        parks: AtomicUsize,
        wakes: AtomicUsize,
    }

    impl Counting {
        fn new() -> Arc<Counting> {
            Arc::new(Counting { inner: DefaultExecutor::new(), parks: AtomicUsize::new(0), wakes: AtomicUsize::new(0) })
        }
        fn parks(&self) -> usize {
            self.parks.load(Ordering::SeqCst)
        }
        fn wakes(&self) -> usize {
            self.wakes.load(Ordering::SeqCst)
        }
    }

    impl Executor for Counting {
        fn run(&self, _lend: Lend<'_>) -> Result<(), String> {
            Err("not used in these tests".to_string())
        }
        fn park_until(&self, ready: &dyn Fn() -> bool) {
            self.parks.fetch_add(1, Ordering::SeqCst);
            self.inner.park_until(ready)
        }
        fn wake(&self) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
            self.inner.wake()
        }
    }

    fn pool_with(exec: &Arc<Counting>) -> Arc<PoolShared> {
        let exec: Arc<dyn Executor> = exec.clone();
        PoolShared::new(exec, None)
    }

    fn task() -> SendTask {
        SendTask {
            func: SendFn::Declared(0), has_receiver: false, n_args: 0, values: encode(&[], 0).unwrap(),
            control: Control::detached(),
        }
    }

    fn done() -> Outcome {
        Outcome::Done(encode(&[], 0).unwrap())
    }

    // ── The slot ─────────────────────────────────────────────────

    #[test]
    fn a_task_is_claimed_once() {
        let slot = TaskSlot::new(task());
        assert!(slot.claim().is_some());
        assert!(slot.claim().is_none());
        // A refused claim changes nothing: the task is still running, not done.
        assert!(!slot.is_done());
    }

    #[test]
    fn a_finished_task_is_not_claimed() {
        let slot = TaskSlot::new(task());
        slot.claim().unwrap();
        slot.finish(done());
        assert!(slot.claim().is_none());
        // A refused claim changes nothing: the outcome is still there to be taken.
        assert!(slot.is_done());
        assert!(matches!(slot.take(), Outcome::Done(_)));
    }

    #[test]
    fn take_returns_the_outcome_that_was_left() {
        let slot = TaskSlot::new(task());
        slot.claim().unwrap();
        slot.finish(Outcome::Panicked("boom".to_string()));
        assert!(matches!(slot.take(), Outcome::Panicked(m) if m == "boom"));
    }

    #[test]
    fn the_outcome_can_be_taken_only_once() {
        let slot = TaskSlot::new(task());
        slot.claim().unwrap();
        slot.finish(done());
        assert!(matches!(slot.take(), Outcome::Done(_)));
        assert!(matches!(slot.take(), Outcome::Panicked(m) if m.contains("already taken")));
    }

    #[test]
    fn a_task_is_done_from_the_moment_its_outcome_is_left_and_stays_done_once_taken() {
        let slot = TaskSlot::new(task());
        assert!(!slot.is_done(), "queued");
        slot.claim().unwrap();
        assert!(!slot.is_done(), "running");
        slot.finish(done());
        assert!(slot.is_done(), "done");
        slot.take();
        assert!(slot.is_done(), "taken");
    }

    #[test]
    fn taking_the_outcome_of_a_task_that_has_not_ended_is_a_panic_that_changes_nothing() {
        let slot = TaskSlot::new(task());
        assert!(matches!(slot.take(), Outcome::Panicked(m) if m.contains("has not ended")));
        // Still queued: it can be claimed, and then finished and taken as usual.
        let claimed = slot.claim();
        assert!(claimed.is_some());
        assert!(matches!(slot.take(), Outcome::Panicked(m) if m.contains("has not ended")));
        slot.finish(done());
        assert!(matches!(slot.take(), Outcome::Done(_)));
    }

    // ── The queue ────────────────────────────────────────────────

    #[test]
    fn the_queue_gives_tasks_in_the_order_they_were_submitted() {
        let pool = pool_with(&Counting::new());
        let (a, b) = (TaskSlot::new(task()), TaskSlot::new(task()));
        pool.submit(a.clone());
        pool.submit(b.clone());
        assert!(Arc::ptr_eq(&pool.next().unwrap(), &a));
        assert!(Arc::ptr_eq(&pool.next().unwrap(), &b));
    }

    #[test]
    fn shutting_down_ends_the_queue_but_not_before_it_is_empty() {
        let pool = pool_with(&Counting::new());
        let a = TaskSlot::new(task());
        pool.submit(a.clone());
        pool.shut_down();
        assert!(Arc::ptr_eq(&pool.next().unwrap(), &a));
        assert!(pool.next().is_none());
    }

    #[test]
    fn shutting_down_wakes_a_worker_that_is_waiting() {
        let pool = pool_with(&Counting::new());
        let worker = pool.clone();
        let handle = std::thread::spawn(move || worker.next().is_none());
        std::thread::sleep(Duration::from_millis(50));
        pool.shut_down();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn a_waiting_worker_is_woken_by_a_submitted_task() {
        let pool = pool_with(&Counting::new());
        let worker = pool.clone();
        let handle = std::thread::spawn(move || worker.next().is_some());
        std::thread::sleep(Duration::from_millis(50));
        pool.submit(TaskSlot::new(task()));
        assert!(handle.join().unwrap());
    }

    // ── The executor ─────────────────────────────────────────────

    #[test]
    fn the_pool_hands_out_the_executor_it_was_built_with() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        let as_dyn: Arc<dyn Executor> = exec.clone();
        assert!(Arc::ptr_eq(pool.executor(), &as_dyn));
    }

    #[test]
    fn a_worker_with_nothing_to_do_parks_through_the_executor() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        let worker = pool.clone();
        let handle = std::thread::spawn(move || worker.next().is_none());
        std::thread::sleep(Duration::from_millis(50));
        assert!(exec.parks() >= 1);
        pool.shut_down();
        handle.join().unwrap();
    }

    #[test]
    fn a_worker_that_finds_a_task_does_not_park() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        pool.submit(TaskSlot::new(task()));
        assert!(pool.next().is_some());
        assert_eq!(exec.parks(), 0);
    }

    #[test]
    fn submitting_a_task_wakes_the_executor() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        pool.submit(TaskSlot::new(task()));
        assert_eq!(exec.wakes(), 1);
    }

    #[test]
    fn shutting_down_wakes_the_executor() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        pool.shut_down();
        assert_eq!(exec.wakes(), 1);
    }

    #[test]
    fn finishing_a_task_leaves_the_outcome_and_wakes_the_executor() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        let slot = TaskSlot::new(task());
        slot.claim().unwrap();
        pool.finish(&slot, done());
        assert!(slot.is_done());
        assert_eq!(exec.wakes(), 1);
    }

    #[test]
    fn a_thread_that_awaits_a_task_parks_until_another_thread_finishes_it() {
        let exec = Counting::new();
        let pool = pool_with(&exec);
        let slot = TaskSlot::new(task());
        let claimed = slot.claim().unwrap();
        let (finisher, other) = (pool.clone(), slot.clone());
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(claimed);
            finisher.finish(&other, Outcome::Panicked("late".to_string()));
        });
        pool.executor().park_until(&|| slot.is_done());
        assert!(matches!(slot.take(), Outcome::Panicked(m) if m == "late"));
        handle.join().unwrap();
    }

    // ── AS5f: growing when a task on a worker has to wait ──────────────────────────────────────

    /// An executor that records the requests for an extra worker, and accepts or refuses them.
    struct Asking {
        inner: DefaultExecutor,
        asked: AtomicUsize,
        accept: bool,
    }

    impl Asking {
        fn new(accept: bool) -> Arc<Asking> {
            Arc::new(Asking { inner: DefaultExecutor::new(), asked: AtomicUsize::new(0), accept })
        }
        fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }
    }

    impl Executor for Asking {
        fn run(&self, _lend: Lend<'_>) -> Result<(), String> {
            Err("not used in these tests".to_string())
        }
        fn park_until(&self, ready: &dyn Fn() -> bool) {
            self.inner.park_until(ready)
        }
        fn park_until_deadline(&self, ready: &dyn Fn() -> bool, deadline: std::time::Instant) -> bool {
            self.inner.park_until_deadline(ready, deadline)
        }
        fn wake(&self) {
            self.inner.wake()
        }
        fn start_extra_worker(&self) -> bool {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.accept
        }
    }

    fn pool_asking(exec: &Arc<Asking>, limits: PoolLimits) -> Arc<PoolShared> {
        let exec: Arc<dyn Executor> = exec.clone();
        PoolShared::with_limits(exec, None, limits)
    }

    fn short() -> PoolLimits {
        PoolLimits { extra_cap: 512, keep_alive: Duration::from_millis(40) }
    }

    #[test]
    fn a_task_that_waits_with_nothing_queued_asks_for_no_worker() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, short());
        pool.begin();
        assert_eq!((pool.blocked_tasks(), exec.asked()), (1, 0));
        pool.end();
        assert_eq!(pool.blocked_tasks(), 0);
    }

    #[test]
    fn a_task_that_waits_while_another_is_queued_asks_for_one_worker() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, short());
        pool.submit(TaskSlot::new(task()));
        assert_eq!(exec.asked(), 0, "nothing waits yet, so the workers asked for are enough");
        pool.begin();
        assert_eq!((exec.asked(), pool.extra_workers()), (1, 1));
        pool.begin();
        assert_eq!(exec.asked(), 2, "every task that waits needs a worker of its own to take its place");
    }

    #[test]
    fn a_task_queued_after_the_workers_are_all_held_asks_for_one() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, short());
        pool.begin();
        assert_eq!(exec.asked(), 0);
        pool.submit(TaskSlot::new(task()));
        assert_eq!((exec.asked(), pool.extra_workers()), (1, 1));
    }

    #[test]
    fn a_second_waiting_task_asks_for_a_second_worker_and_the_cap_stops_it() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, PoolLimits { extra_cap: 2, keep_alive: Duration::from_millis(40) });
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        pool.begin();
        assert_eq!((exec.asked(), pool.extra_workers()), (2, 2));
        pool.begin();
        assert_eq!((exec.asked(), pool.extra_workers()), (2, 2), "the cap of 2 extra workers holds");
    }

    #[test]
    fn a_cap_of_zero_turns_the_growing_off() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, PoolLimits { extra_cap: 0, keep_alive: Duration::from_millis(40) });
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        assert_eq!((exec.asked(), pool.extra_workers()), (0, 0));
    }

    #[test]
    fn a_host_that_cannot_start_a_worker_is_asked_once_and_not_counted() {
        let exec = Asking::new(false);
        let pool = pool_asking(&exec, short());
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        pool.begin();
        pool.submit(TaskSlot::new(task()));
        assert_eq!(exec.asked(), 1, "once refused, the pool stops asking");
        assert_eq!(pool.extra_workers(), 0, "and a worker that was refused is not counted");
    }

    #[test]
    fn an_extra_worker_that_has_started_is_one_that_is_running_and_not_one_on_its_way() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, short());
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        assert_eq!(pool.extra_workers(), 1);
        pool.extra_started();
        assert_eq!(pool.extra_workers(), 1, "the same worker, now running");
        pool.end();
        pool.begin();
        assert_eq!(exec.asked(), 1, "one extra worker covers one waiting task, so this one asks for no more");
    }

    #[test]
    fn an_extra_worker_with_nothing_to_do_retires_after_the_keep_alive_and_a_normal_one_does_not() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, short());
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        pool.extra_started();
        // Take the queued task, as a worker would.
        assert!(matches!(pool.next_for(true), Next::Task(_)));
        let began = std::time::Instant::now();
        assert!(matches!(pool.next_for(true), Next::Retire));
        assert!(began.elapsed() >= Duration::from_millis(40), "it waited out the keep-alive");
        assert_eq!(pool.extra_workers(), 0, "a retired worker is no longer counted");

        // A worker that was asked for at the start waits for work for good: it retires at no time.
        let pool2 = pool_asking(&exec, short());
        let waiter = {
            let pool2 = pool2.clone();
            std::thread::spawn(move || matches!(pool2.next_for(false), Next::Stop))
        };
        std::thread::sleep(Duration::from_millis(150));
        pool2.shut_down();
        assert!(waiter.join().unwrap(), "it was still waiting after three keep-alives and stopped with the pool");
    }

    #[test]
    fn a_retiring_worker_leaves_the_count_so_the_next_task_asks_for_a_new_one() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, short());
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        pool.extra_started();
        assert!(matches!(pool.next_for(true), Next::Task(_)));
        assert!(matches!(pool.next_for(true), Next::Retire));
        pool.submit(TaskSlot::new(task()));
        assert_eq!(exec.asked(), 2, "the worker that retired no longer covers the task that waits");
    }

    #[test]
    fn a_shut_down_pool_stops_an_extra_worker_at_once() {
        let exec = Asking::new(true);
        let pool = pool_asking(&exec, PoolLimits { extra_cap: 4, keep_alive: Duration::from_secs(30) });
        pool.submit(TaskSlot::new(task()));
        pool.begin();
        pool.extra_started();
        assert!(matches!(pool.next_for(true), Next::Task(_)));
        pool.shut_down();
        let began = std::time::Instant::now();
        assert!(matches!(pool.next_for(true), Next::Stop));
        assert!(began.elapsed() < Duration::from_secs(5));
    }

    // ── Handles that are dropped (AS6) ──────────────────────────────────────────

    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// Collect the reports of the whole test process. Every test names its failure with a text of its
    /// own, so the tests can run side by side.
    fn collect_reports() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            crate::interpreter::detached::set_reporter(Some(Arc::new(|m: &str| {
                SEEN.lock().unwrap().push(m.to_string());
            })));
        });
    }

    fn times_reported(text: &str) -> usize {
        SEEN.lock().unwrap().iter().filter(|m| m.contains(text)).count()
    }

    fn ended_with(slot: &Arc<TaskSlot>, outcome: Outcome) {
        let _task = slot.claim().expect("the slot was queued");
        slot.finish(outcome);
    }

    #[test]
    fn a_handle_dropped_after_its_task_panicked_reports_the_panic_once() {
        collect_reports();
        let slot = TaskSlot::new(task());
        let handle = SlotRef::new(slot.clone());
        ended_with(&slot, Outcome::Panicked("detached-panic-before".to_string()));
        assert_eq!(times_reported("detached-panic-before"), 0, "nothing is reported while the handle lives");
        drop(handle);
        assert_eq!(times_reported("detached-panic-before"), 1);
        assert!(SEEN.lock().unwrap().iter().any(|m| m == "a task panicked and nobody awaited it: detached-panic-before"));
        slot.detach();
        assert_eq!(times_reported("detached-panic-before"), 1, "a second detach reports nothing more");
    }

    #[test]
    fn a_handle_dropped_before_its_task_ends_reports_when_the_task_does() {
        collect_reports();
        let slot = TaskSlot::new(task());
        drop(SlotRef::new(slot.clone()));
        assert_eq!(times_reported("detached-panic-after"), 0, "the task has not ended");
        ended_with(&slot, Outcome::Panicked("detached-panic-after".to_string()));
        assert_eq!(times_reported("detached-panic-after"), 1);
    }

    #[test]
    fn a_failure_is_reported_with_its_value() {
        collect_reports();
        let slot = TaskSlot::new(task());
        ended_with(&slot, Outcome::Failed(encode(&[crate::interpreter::value::Value::str_from("detached-fail-value")], 0).unwrap()));
        drop(SlotRef::new(slot.clone()));
        assert!(SEEN.lock().unwrap().iter().any(|m| m == "a task failed and nobody awaited it: detached-fail-value"));
    }

    #[test]
    fn an_awaited_task_is_not_reported() {
        collect_reports();
        let slot = TaskSlot::new(task());
        let handle = SlotRef::new(slot.clone());
        ended_with(&slot, Outcome::Panicked("detached-awaited".to_string()));
        let taken = handle.into_slot();
        assert!(matches!(taken.take(), Outcome::Panicked(_)));
        drop(taken);
        slot.detach();
        assert_eq!(times_reported("detached-awaited"), 0, "the outcome was taken by the await");
    }

    #[test]
    fn a_task_that_returned_or_was_cancelled_is_not_reported() {
        collect_reports();
        let done = TaskSlot::new(task());
        ended_with(&done, Outcome::Done(encode(&[crate::interpreter::value::Value::Int(1)], 0).unwrap()));
        drop(SlotRef::new(done));
        let cancelled = TaskSlot::new(task());
        ended_with(&cancelled, Outcome::Cancelled);
        drop(SlotRef::new(cancelled.clone()));
        assert_eq!(SEEN.lock().unwrap().iter().filter(|m| m.contains("nobody awaited it: 1")).count(), 0);
        assert!(!SEEN.lock().unwrap().iter().any(|m| m.contains("cancel")));
    }

    #[test]
    fn a_task_of_a_scope_is_not_reported_when_its_handle_is_dropped() {
        collect_reports();
        let mut t = task();
        t.control = Control::in_scope(CancelToken::new(None));
        let slot = TaskSlot::new(t);
        ended_with(&slot, Outcome::Panicked("detached-scoped".to_string()));
        drop(SlotRef::new(slot.clone()));
        assert_eq!(times_reported("detached-scoped"), 0, "the end of the block of the scope raises it");
    }

    #[test]
    fn a_clone_of_a_handle_does_not_detach_the_task() {
        collect_reports();
        let slot = TaskSlot::new(task());
        ended_with(&slot, Outcome::Panicked("detached-clone".to_string()));
        let handle = SlotRef::new(slot.clone());
        drop(handle.clone());
        assert_eq!(times_reported("detached-clone"), 0, "only the handle itself detaches");
        drop(handle);
        assert_eq!(times_reported("detached-clone"), 1);
    }
}
