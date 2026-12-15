// src/interpreter/executor.rs
//! Who runs the workers: the interface between the thread pool and the program that hosts it
//! (docs/ASYNC_SYNC_DESIGN.md, AS3b).
//!
//! The runtime keeps the task queue and builds one interpreter per worker. It does not start
//! threads itself. An [`Executor`] is lent the work: it is handed a [`Lend`] that holds the worker
//! loops and the program's own `main`, and it decides which threads (or fibers) run them. The
//! default executor, [`DefaultExecutor`], gives every worker an operating-system thread. An engine
//! that owns its threads, pins them to cores or runs fibers brings an executor of its own.
//!
//! Every wait of the pool goes through the executor as well: [`Executor::park_until`] blocks the
//! caller until a condition holds, and [`Executor::wake`] tells the executor that something the
//! pool waits on has changed. A host that schedules fibers can park a fiber there instead of
//! blocking a thread.
//!
//! # What a host has to guarantee
//!
//! * `run` starts `Lend::workers()` workers, calls `Lend::run_main` exactly once on the calling
//!   thread, calls `Lend::stop` after it, and returns only when every worker has returned.
//! * A thread or fiber that runs a worker has at least [`WORKER_STACK_BYTES`] of stack. The
//!   runtime cannot check this.
//! * `park_until(ready)` returns only once `ready()` has returned true, and must not miss a
//!   `wake` that arrives between the last `ready()` call and the moment the caller is parked.
//! * `wake` is called after the state a waiter looks at has changed, and never while the caller
//!   holds a lock that `ready` takes.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

use crate::stack::WORKER_STACK_BYTES;

/// What the program hands to an executor to run: the worker loops and the program's `main`.
pub struct Lend<'a> {
    workers:  usize,
    worker:   &'a (dyn Fn(usize) + Sync),
    main:     &'a mut dyn FnMut(),
    stop:     &'a (dyn Fn() + Sync),
    main_ran: bool,
}

impl<'a> Lend<'a> {
    pub(crate) fn new(
        workers: usize,
        worker:  &'a (dyn Fn(usize) + Sync),
        main:    &'a mut dyn FnMut(),
        stop:    &'a (dyn Fn() + Sync),
    ) -> Lend<'a> {
        Lend { workers, worker, main, stop, main_ran: false }
    }

    /// How many workers to start. The runtime has already settled the number (an explicit count,
    /// the executor's own preference or the default), so a host starts exactly this many.
    pub fn workers(&self) -> usize {
        self.workers
    }

    /// The loop of one worker. A host calls `worker()(i)` for each `i` in `0..workers()`, each on a
    /// thread or fiber of its own. The call returns after `stop` is called and the queue is empty.
    /// The returned reference does not borrow the `Lend`, so it can go to another thread.
    pub fn worker(&self) -> &'a (dyn Fn(usize) + Sync) {
        self.worker
    }

    /// The function that ends the workers, for a host that needs to call it from somewhere other
    /// than the thread that holds the `Lend`. Calling it more than once does no harm.
    pub fn stop_fn(&self) -> &'a (dyn Fn() + Sync) {
        self.stop
    }

    /// Tell the workers to end once the queue is empty. Calling it more than once does no harm.
    pub fn stop(&self) {
        (self.stop)()
    }

    /// Run the program's `main` on the calling thread, and return when it ends.
    ///
    /// # Panics
    ///
    /// When called more than once: `main` runs once.
    pub fn run_main(&mut self) {
        assert!(!self.main_ran, "Lend::run_main was called more than once");
        self.main_ran = true;
        (self.main)()
    }
}

/// The host of the worker pool.
pub trait Executor: Send + Sync {
    /// Start the workers, run `main` and, after it, stop the workers and wait for them to return.
    ///
    /// Blocking: the thread that calls `run` is the one that runs `main`. An `Err` means the
    /// workers could not be started; `main` has not run then, and the error text is shown as the
    /// reason the program did not start. A host that started some workers before it failed calls
    /// `Lend::stop` so that they end.
    fn run(&self, lend: Lend<'_>) -> Result<(), String>;

    /// Block the caller until `ready()` returns true. Called by a worker with no task to run, and
    /// by a task that waits for another one. `ready` is cheap, takes no executor lock and may be
    /// called many times.
    fn park_until(&self, ready: &dyn Fn() -> bool);

    /// Something a parked caller waits on has changed: a task was queued, a task ended, or the
    /// pool is shutting down. Parked callers look at their condition again.
    fn wake(&self);

    /// Like [`Executor::park_until`], but also returns when `deadline` has passed: `true` when `ready()`
    /// held, `false` when the time ran out first. `ready` is looked at one last time at the deadline, so
    /// a change that came just then is not lost. Used by the timed waits (`acquire_timeout`,
    /// `recv_timeout`, `wait_timeout`).
    ///
    /// The default polls every millisecond, so that a host written before timed waits keeps working. A
    /// host that can sleep until a time, or park a fiber with a timer, overrides it.
    fn park_until_deadline(&self, ready: &dyn Fn() -> bool, deadline: std::time::Instant) -> bool {
        loop {
            if ready() {
                return true;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::sleep((deadline - now).min(std::time::Duration::from_millis(1)));
        }
    }

    /// Start one more worker beyond the `Lend::workers()` that `run` started (AS5f). The pool asks for
    /// one when a task on a worker has to wait and a task is queued, so that the number of workers able
    /// to run stays the number that was asked for: the `block_in_place` model of tokio. The new worker
    /// runs `Lend::worker` with an index of `Lend::workers()` or more, and ends when the pool tells it
    /// to (a worker with that index that has nothing to do for a while returns on its own).
    ///
    /// Called from a worker thread while `run` is running. `true` means that a worker will be started;
    /// `false`, the default, means that this host cannot, and the pool goes on with the workers it has,
    /// as it did before AS5f, so a host written before keeps working.
    fn start_extra_worker(&self) -> bool {
        false
    }

    /// How many workers this executor wants when nothing else sets the number. `None` leaves it to
    /// the runtime's default. An explicit count (`--workers`, `UBEL_WORKERS`, the API) wins.
    fn preferred_workers(&self) -> Option<usize> {
        None
    }
}

/// Ends the workers when it is dropped, so that a panic in `main` does not leave them parked for
/// ever inside the thread scope that waits for them.
struct StopOnDrop<'a>(&'a (dyn Fn() + Sync));

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        (self.0)()
    }
}

/// One operating-system thread per worker, started inside a thread scope that ends when `main`
/// does. Callers park on one condition variable.
pub struct DefaultExecutor {
    lock: Mutex<()>,
    cv:   Condvar,
    /// Extra workers the pool has asked for and the manager has not started yet (AS5f).
    extra_requests: AtomicUsize,
    /// How many extra workers were started, which numbers them after the ones `run` starts.
    extras_started: AtomicUsize,
    /// True while `run` is running and can still start a worker.
    accepting: AtomicBool,
}

impl DefaultExecutor {
    pub fn new() -> DefaultExecutor {
        DefaultExecutor {
            lock: Mutex::new(()),
            cv: Condvar::new(),
            extra_requests: AtomicUsize::new(0),
            extras_started: AtomicUsize::new(0),
            accepting: AtomicBool::new(false),
        }
    }

    /// The thread that starts the extra workers. A worker cannot start a scoped thread itself, because
    /// it does not hold the scope, so it asks (`start_extra_worker`) and this thread, which does, starts
    /// it. It ends when `run` closes.
    fn manage_extras<'scope, 'env>(
        &'env self,
        scope: &'scope std::thread::Scope<'scope, 'env>,
        worker: &'env (dyn Fn(usize) + Sync),
        base: usize,
    ) {
        loop {
            {
                let mut guard = self.lock.lock().unwrap();
                while self.extra_requests.load(Ordering::SeqCst) == 0 && self.accepting.load(Ordering::SeqCst) {
                    guard = self.cv.wait(guard).unwrap();
                }
                if !self.accepting.load(Ordering::SeqCst) {
                    return;
                }
            }
            for _ in 0..self.extra_requests.swap(0, Ordering::SeqCst) {
                let index = base + self.extras_started.fetch_add(1, Ordering::SeqCst);
                // A thread that cannot be started leaves the pool one worker short, as it was before.
                let _ = std::thread::Builder::new()
                    .name(format!("ubel-worker-{index}"))
                    .stack_size(WORKER_STACK_BYTES)
                    .spawn_scoped(scope, move || worker(index));
            }
        }
    }
}

/// Stops accepting requests for extra workers when it is dropped, and tells the manager so.
struct CloseOnDrop<'a>(&'a DefaultExecutor);

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.accepting.store(false, Ordering::SeqCst);
        self.0.wake();
    }
}

impl Default for DefaultExecutor {
    fn default() -> Self {
        DefaultExecutor::new()
    }
}

impl Executor for DefaultExecutor {
    fn run(&self, mut lend: Lend<'_>) -> Result<(), String> {
        let worker = lend.worker();
        let stop = lend.stop_fn();
        let base = lend.workers();
        self.extra_requests.store(0, Ordering::SeqCst);
        self.extras_started.store(0, Ordering::SeqCst);
        self.accepting.store(true, Ordering::SeqCst);
        std::thread::scope(|scope| -> Result<(), String> {
            let _stop_when_done = StopOnDrop(stop);
            // Dropped first: no request for a worker is taken once the program is over.
            let _close_when_done = CloseOnDrop(self);
            for i in 0..lend.workers() {
                let started = std::thread::Builder::new()
                    .name(format!("ubel-worker-{i}"))
                    .stack_size(WORKER_STACK_BYTES)
                    .spawn_scoped(scope, move || worker(i));
                if let Err(e) = started {
                    return Err(format!("cannot start a worker thread: {e}"));
                }
            }
            let managed = std::thread::Builder::new()
                .name("ubel-worker-manager".to_string())
                .spawn_scoped(scope, move || self.manage_extras(scope, worker, base));
            if let Err(e) = managed {
                return Err(format!("cannot start a worker thread: {e}"));
            }
            lend.run_main();
            Ok(())
        })
    }

    fn start_extra_worker(&self) -> bool {
        if !self.accepting.load(Ordering::SeqCst) {
            return false;
        }
        self.extra_requests.fetch_add(1, Ordering::SeqCst);
        self.wake();
        true
    }

    fn park_until(&self, ready: &dyn Fn() -> bool) {
        let mut guard = self.lock.lock().unwrap();
        while !ready() {
            guard = self.cv.wait(guard).unwrap();
        }
    }

    fn park_until_deadline(&self, ready: &dyn Fn() -> bool, deadline: std::time::Instant) -> bool {
        let mut guard = self.lock.lock().unwrap();
        loop {
            if ready() {
                return true;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            guard = self.cv.wait_timeout(guard, deadline - now).unwrap().0;
        }
    }

    fn wake(&self) {
        // Taking the lock first means a caller that has just seen `ready()` false is already
        // inside `wait` by the time the notification is sent, so it cannot be missed.
        drop(self.lock.lock().unwrap());
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_timed_park_gives_up_at_the_deadline_and_says_so() {
        let exec = DefaultExecutor::new();
        let started = std::time::Instant::now();
        let ready = exec.park_until_deadline(&|| false, started + Duration::from_millis(40));
        assert!(!ready);
        assert!(started.elapsed() >= Duration::from_millis(40));
    }

    #[test]
    fn a_timed_park_returns_at_once_when_the_condition_holds_and_a_wake_ends_it_early() {
        let exec = Arc::new(DefaultExecutor::new());
        assert!(exec.park_until_deadline(&|| true, std::time::Instant::now() + Duration::from_secs(60)));
        let flag = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (exec, flag) = (exec.clone(), flag.clone());
            std::thread::spawn(move || {
                let began = std::time::Instant::now();
                let ready = exec.park_until_deadline(&|| flag.load(Ordering::SeqCst), began + Duration::from_secs(30));
                (ready, began.elapsed())
            })
        };
        std::thread::sleep(Duration::from_millis(40));
        flag.store(true, Ordering::SeqCst);
        exec.wake();
        let (ready, took) = waiter.join().unwrap();
        assert!(ready, "released by the wake, not by the deadline");
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    /// A host that only knows `park_until` and `wake` still gets a timed park, by polling.
    struct OldHost;
    impl Executor for OldHost {
        fn run(&self, _lend: Lend<'_>) -> Result<(), String> { Ok(()) }
        fn park_until(&self, ready: &dyn Fn() -> bool) { while !ready() { std::thread::yield_now(); } }
        fn wake(&self) {}
    }

    #[test]
    fn a_host_without_a_timed_park_gets_the_polling_default() {
        let host = OldHost;
        let started = std::time::Instant::now();
        assert!(!host.park_until_deadline(&|| false, started + Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(30));
        let flag = AtomicBool::new(false);
        let later = std::time::Instant::now() + Duration::from_secs(30);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                flag.store(true, Ordering::SeqCst);
            });
            assert!(host.park_until_deadline(&|| flag.load(Ordering::SeqCst), later));
        });
    }

    #[test]
    fn a_lend_gives_back_the_pieces_it_was_made_from() {
        let seen = AtomicUsize::new(0);
        let stops = AtomicUsize::new(0);
        let worker = |i: usize| {
            seen.fetch_add(i + 1, Ordering::SeqCst);
        };
        let stop = || {
            stops.fetch_add(1, Ordering::SeqCst);
        };
        let mut main = || {};
        let lend = Lend::new(3, &worker, &mut main, &stop);
        assert_eq!(lend.workers(), 3);
        lend.worker()(4);
        assert_eq!(seen.load(Ordering::SeqCst), 5);
        lend.stop();
        (lend.stop_fn())();
        assert_eq!(stops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn main_runs_when_the_host_asks_for_it() {
        let ran = AtomicUsize::new(0);
        let worker = |_: usize| {};
        let stop = || {};
        let mut main = || {
            ran.fetch_add(1, Ordering::SeqCst);
        };
        let mut lend = Lend::new(0, &worker, &mut main, &stop);
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        lend.run_main();
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }

    #[test]
    #[should_panic(expected = "more than once")]
    fn main_cannot_run_twice() {
        let worker = |_: usize| {};
        let stop = || {};
        let mut main = || {};
        let mut lend = Lend::new(0, &worker, &mut main, &stop);
        lend.run_main();
        lend.run_main();
    }

    /// Run `DefaultExecutor` over workers that wait for the stop signal, as the real ones do.
    fn run_default(workers: usize, main_body: impl FnMut() + Send) -> (Vec<String>, usize, Result<(), String>) {
        let stopped = AtomicBool::new(false);
        let names = Mutex::new(Vec::<String>::new());
        let stops = AtomicUsize::new(0);
        let worker = |_: usize| {
            names.lock().unwrap().push(std::thread::current().name().unwrap_or("").to_string());
            while !stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let stop = || {
            stops.fetch_add(1, Ordering::SeqCst);
            stopped.store(true, Ordering::SeqCst);
        };
        let mut main = main_body;
        let result = DefaultExecutor::new().run(Lend::new(workers, &worker, &mut main, &stop));
        let mut names = names.into_inner().unwrap();
        names.sort();
        (names, stops.load(Ordering::SeqCst), result)
    }

    #[test]
    fn the_default_executor_gives_every_worker_a_named_thread() {
        let (names, _, result) = run_default(3, || {});
        assert!(result.is_ok());
        assert_eq!(names, vec!["ubel-worker-0", "ubel-worker-1", "ubel-worker-2"]);
    }

    #[test]
    fn the_default_executor_runs_main_on_the_calling_thread_and_then_stops() {
        let caller = std::thread::current().id();
        let main_thread = Mutex::new(None);
        let (_, stops, result) = run_default(2, || {
            *main_thread.lock().unwrap() = Some(std::thread::current().id());
        });
        assert!(result.is_ok());
        assert_eq!(*main_thread.lock().unwrap(), Some(caller));
        assert!(stops >= 1, "the workers were never told to stop");
    }

    #[test]
    fn the_default_executor_stops_the_workers_when_main_panics() {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = run_default(2, || panic!("main failed"));
        }));
        // The scope returned instead of waiting for workers that nobody stopped.
        assert!(outcome.is_err());
    }

    #[test]
    fn park_until_returns_at_once_when_the_condition_already_holds() {
        DefaultExecutor::new().park_until(&|| true);
    }

    #[test]
    fn park_until_waits_for_the_condition_and_a_wake() {
        let exec = Arc::new(DefaultExecutor::new());
        let flag = Arc::new(AtomicBool::new(false));
        let returned = Arc::new(AtomicBool::new(false));
        let handle = {
            let (exec, flag, returned) = (exec.clone(), flag.clone(), returned.clone());
            std::thread::spawn(move || {
                exec.park_until(&|| flag.load(Ordering::SeqCst));
                returned.store(true, Ordering::SeqCst);
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!returned.load(Ordering::SeqCst));
        // A wake with the condition still false does not release the caller.
        exec.wake();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!returned.load(Ordering::SeqCst));
        flag.store(true, Ordering::SeqCst);
        exec.wake();
        handle.join().unwrap();
        assert!(returned.load(Ordering::SeqCst));
    }

    #[test]
    fn a_wake_sent_while_a_caller_is_deciding_to_park_is_not_lost() {
        let exec = Arc::new(DefaultExecutor::new());
        let flag = Arc::new(AtomicBool::new(false));
        let deciding = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let parker = {
            let (exec, flag, deciding) = (exec.clone(), flag.clone(), deciding.clone());
            std::thread::spawn(move || {
                exec.park_until(&|| {
                    let seen = flag.load(Ordering::SeqCst);
                    if !seen {
                        // The window between looking at the condition and starting to wait.
                        deciding.store(true, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    seen
                });
                tx.send(()).unwrap();
            })
        };
        while !deciding.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        flag.store(true, Ordering::SeqCst);
        exec.wake();
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "the wake was lost: the parked caller never saw that the condition holds"
        );
        parker.join().unwrap();
    }

    #[test]
    fn one_wake_releases_every_parked_caller() {
        let exec = Arc::new(DefaultExecutor::new());
        let flag = Arc::new(AtomicBool::new(false));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let (exec, flag) = (exec.clone(), flag.clone());
                std::thread::spawn(move || exec.park_until(&|| flag.load(Ordering::SeqCst)))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(50));
        flag.store(true, Ordering::SeqCst);
        exec.wake();
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn the_default_executor_has_no_preferred_worker_count() {
        assert_eq!(DefaultExecutor::new().preferred_workers(), None);
    }

    // ── AS5f: extra workers ────────────────────────────────────────────────────────────────────

    #[test]
    fn a_host_written_before_cannot_start_an_extra_worker() {
        assert!(!OldHost.start_extra_worker());
    }

    #[test]
    fn the_default_executor_starts_extra_workers_with_the_next_indices_while_it_runs() {
        let exec = DefaultExecutor::new();
        assert!(!exec.start_extra_worker(), "nothing runs yet, so nothing can be started");
        let stopped = AtomicBool::new(false);
        let seen = Mutex::new(Vec::<(usize, String)>::new());
        let worker = |i: usize| {
            seen.lock().unwrap().push((i, std::thread::current().name().unwrap_or("").to_string()));
            while !stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let stop = || stopped.store(true, Ordering::SeqCst);
        let mut main = || {
            assert!(exec.start_extra_worker());
            assert!(exec.start_extra_worker());
            for _ in 0..500 {
                if seen.lock().unwrap().len() == 3 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let result = exec.run(Lend::new(1, &worker, &mut main, &stop));
        assert!(result.is_ok());
        let mut seen = seen.into_inner().unwrap();
        seen.sort();
        assert_eq!(
            seen,
            vec![
                (0, "ubel-worker-0".to_string()),
                (1, "ubel-worker-1".to_string()),
                (2, "ubel-worker-2".to_string()),
            ],
            "the workers asked for come first and the extra ones follow, numbered in the order they were asked for"
        );
        assert!(!exec.start_extra_worker(), "and nothing can be started once the run is over");
    }

    #[test]
    fn a_run_ends_with_its_extra_workers_and_the_manager_gone() {
        // The scope that holds the threads only ends when every one has returned, so `run` coming back
        // is the proof that the manager and the extra workers ended.
        let exec = DefaultExecutor::new();
        let stopped = AtomicBool::new(false);
        let worker = |_: usize| {
            while !stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let stop = || stopped.store(true, Ordering::SeqCst);
        let mut main = || {
            assert!(exec.start_extra_worker());
        };
        let began = std::time::Instant::now();
        assert!(exec.run(Lend::new(2, &worker, &mut main, &stop)).is_ok());
        assert!(began.elapsed() < Duration::from_secs(10));
    }
}
