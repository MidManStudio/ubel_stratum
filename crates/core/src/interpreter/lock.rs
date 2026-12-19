// src/interpreter/lock.rs
//! The lock behind `Mutex<T>` and `RwLock<T>` (docs/ASYNC_SYNC_DESIGN.md, AS5b).
//!
//! A `SyncShared` locks for one access, so its lock can be an ordinary mutex held for that long. A
//! guard holds its lock for a whole `using` block, across statements and calls, so the lock here is
//! a state that is taken and let go, not a guard of the operating system: a `MutexGuard` of the
//! standard library could not be kept in a value of the program.
//!
//! The contents are kept as plain data (`Sent`) behind an ordinary mutex that is held only for the
//! moment of reading or replacing them. The logical lock is `state`:
//!
//! - `Mutex`: 0 free, 1 held.
//! - `RwLock`: 0 free, `n > 0` readers, -1 a writer.
//!
//! Taking a lock that is not free parks the caller through the executor (`park.rs`), after the
//! count of waiters is raised; letting go clears the owner, frees the state, and wakes when someone
//! waits, so a wake is never missed and a lock nobody waits for costs a load.
//!
//! A thread that asks for a lock it already holds would wait for itself, so it is told instead: for a
//! `Mutex`, for a write lock, and for a write lock asked for by a thread that holds a read lock. A
//! thread may take a read lock again while it holds one. A `RwLock` prefers writers: a new reader
//! waits while a writer waits, unless the thread already holds a read lock, which would otherwise wait
//! for a writer that waits for it.

use std::cell::RefCell;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use super::cancel::{Cancelled, CANCELLED_MSG};
use super::park;
use super::send::{self, Sent};
use super::value::Value;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// A number for this thread that is never 0.
    static TOKEN: u64 = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    /// The read locks this thread holds, by the address of the lock, once for each hold.
    static READS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn this_thread() -> u64 {
    TOKEN.with(|t| *t)
}

/// Has the time of a wait with a deadline run out? A wait with none never does.
fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|at| Instant::now() >= at)
}

/// What a guard holds the lock for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardMode {
    /// The one holder of a `Mutex`.
    Exclusive,
    /// One of many holders of a `RwLock`, reading.
    Read,
    /// The one holder of a `RwLock`, writing.
    Write,
}

impl GuardMode {
    /// Does the guard change the contents, so that they are put back when it ends?
    pub fn writes(self) -> bool {
        !matches!(self, GuardMode::Read)
    }
}

/// Which type the lock is, for messages and for the modes it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    Mutex,
    RwLock,
    /// `AsyncMutex<T>` (AS5e part 2): a `Mutex` whose lock is awaited.
    AsyncMutex,
}

impl LockKind {
    pub fn name(self) -> &'static str {
        match self {
            LockKind::Mutex  => "Mutex",
            LockKind::RwLock => "RwLock",
            LockKind::AsyncMutex => "AsyncMutex",
        }
    }
}

pub struct LockCell {
    kind: LockKind,
    /// The contents as plain data, held only while they are read or replaced.
    data: Mutex<Sent>,
    state: AtomicI64,
    /// The thread that holds a `Mutex` or a write lock, or 0.
    owner: AtomicU64,
    /// Threads that wait for the lock: letting go wakes only when this is not 0.
    waiters: AtomicUsize,
    /// Writers that wait, so that new readers can let them in first.
    writers_waiting: AtomicUsize,
}

impl LockCell {
    /// A lock holding `value`. Fails when the value is not plain data (a closure, a `Shared`, a task).
    pub fn new(kind: LockKind, value: &Value, declared_functions: usize) -> Result<LockCell, String> {
        let sent = send::encode(std::slice::from_ref(value), declared_functions)?;
        Ok(LockCell {
            kind,
            data: Mutex::new(sent),
            state: AtomicI64::new(0),
            owner: AtomicU64::new(0),
            waiters: AtomicUsize::new(0),
            writers_waiting: AtomicUsize::new(0),
        })
    }

    pub fn kind(&self) -> LockKind {
        self.kind
    }

    fn address(&self) -> usize {
        self as *const LockCell as usize
    }

    fn holds_read(&self) -> bool {
        let me = self.address();
        READS.with(|r| r.borrow().contains(&me))
    }

    /// A private copy of the contents as they were when the last guard that changed them ended.
    pub fn load(&self) -> Value {
        let data = self.data.lock().unwrap_or_else(|e| e.into_inner());
        data.decode_cloned().into_iter().next().expect("a lock always holds one value")
    }

    /// Replace the contents. When the value cannot be copied the contents stay as they were.
    pub fn store(&self, value: &Value, declared_functions: usize) -> Result<(), String> {
        let sent = send::encode(std::slice::from_ref(value), declared_functions)?;
        *self.data.lock().unwrap_or_else(|e| e.into_inner()) = sent;
        Ok(())
    }

    /// Take the lock in `mode`, waiting through the executor while it is taken. A thread that holds it
    /// in a way that makes the wait endless gets an error instead.
    pub fn acquire(&self, mode: GuardMode) -> Result<(), String> {
        self.acquire_until(mode, None).map(|_| ())
    }

    /// `acquire` that gives up at `deadline` (AS5e part 2): `Ok(true)` when the lock was taken and
    /// `Ok(false)` when the time ran out first. The lock is looked at once more at the deadline, so a
    /// lock that is free is taken even when the deadline is already past. A thread that holds the lock
    /// in a way that makes the wait endless gets the same error as `acquire`: the wait could only end
    /// at the deadline with nothing gained. `None` waits for good.
    pub fn acquire_until(&self, mode: GuardMode, deadline: Option<Instant>) -> Result<bool, String> {
        let me = this_thread();
        let name = self.kind.name();
        match mode {
            GuardMode::Exclusive | GuardMode::Write => {
                if self.owner.load(Ordering::SeqCst) == me {
                    return Err(format!(
                        "this `{name}` is already locked by this task: code that runs under its guard reached the same lock again"
                    ));
                }
                if mode == GuardMode::Write && self.holds_read() {
                    return Err(
                        "this `RwLock` is already read-locked by this task: a write lock would wait for the read lock to end"
                            .to_string(),
                    );
                }
                let writes = mode == GuardMode::Write;
                if writes {
                    self.writers_waiting.fetch_add(1, Ordering::SeqCst);
                }
                loop {
                    if self.state.compare_exchange(0, if writes { -1 } else { 1 }, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        self.owner.store(me, Ordering::SeqCst);
                        if writes {
                            self.writers_waiting.fetch_sub(1, Ordering::SeqCst);
                        }
                        return Ok(true);
                    }
                    if expired(deadline) {
                        if writes {
                            // Readers were held back for this writer: they may go in now.
                            self.writers_waiting.fetch_sub(1, Ordering::SeqCst);
                            if self.waiters.load(Ordering::SeqCst) > 0 {
                                park::wake();
                            }
                        }
                        return Ok(false);
                    }
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    let parked = self.park(deadline, &|| self.state.load(Ordering::SeqCst) == 0);
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    if parked.is_err() {
                        // A cancelled writer leaves the queue it joined: the readers it held back
                        // may go in now.
                        if writes {
                            self.writers_waiting.fetch_sub(1, Ordering::SeqCst);
                            if self.waiters.load(Ordering::SeqCst) > 0 {
                                park::wake();
                            }
                        }
                        return Err(CANCELLED_MSG.to_string());
                    }
                }
            }
            GuardMode::Read => {
                if self.owner.load(Ordering::SeqCst) == me {
                    return Err(
                        "this `RwLock` is already write-locked by this task: a read lock would wait for the write lock to end"
                            .to_string(),
                    );
                }
                let already = self.holds_read();
                loop {
                    let s = self.state.load(Ordering::SeqCst);
                    let writers = self.writers_waiting.load(Ordering::SeqCst);
                    if s >= 0 && (writers == 0 || already)
                        && self.state.compare_exchange(s, s + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                    {
                        let me_addr = self.address();
                        READS.with(|r| r.borrow_mut().push(me_addr));
                        return Ok(true);
                    }
                    if expired(deadline) {
                        return Ok(false);
                    }
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    let parked = self.park(deadline, &|| {
                        self.state.load(Ordering::SeqCst) >= 0
                            && (already || self.writers_waiting.load(Ordering::SeqCst) == 0)
                    });
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    if parked.is_err() {
                        return Err(CANCELLED_MSG.to_string());
                    }
                }
            }
        }
    }

    /// Wait through the executor until `ready` holds, or until `deadline` when there is one.
    fn park(&self, deadline: Option<Instant>, ready: &dyn Fn() -> bool) -> Result<(), Cancelled> {
        match deadline {
            None => park::park_until(ready),
            Some(at) => park::park_until_deadline(ready, at).map(|_| ()),
        }
    }

    /// Take the lock in `mode` only if it can be taken now (AS5e part 2). `false` when it cannot, and
    /// that includes a thread that holds it itself: nothing waits here, so nothing could hang, and
    /// the answer is the same one any other thread would get.
    pub fn try_acquire(&self, mode: GuardMode) -> bool {
        match mode {
            GuardMode::Exclusive | GuardMode::Write => {
                let taken = self
                    .state
                    .compare_exchange(0, if mode == GuardMode::Write { -1 } else { 1 }, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok();
                if taken {
                    self.owner.store(this_thread(), Ordering::SeqCst);
                }
                taken
            }
            GuardMode::Read => {
                let already = self.holds_read();
                loop {
                    let s = self.state.load(Ordering::SeqCst);
                    if s < 0 || (self.writers_waiting.load(Ordering::SeqCst) != 0 && !already) {
                        return false;
                    }
                    if self.state.compare_exchange(s, s + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        let me_addr = self.address();
                        READS.with(|r| r.borrow_mut().push(me_addr));
                        return true;
                    }
                }
            }
        }
    }

    /// Let go of a lock taken in `mode`, and wake the waiters when there are some.
    pub fn release(&self, mode: GuardMode) {
        match mode {
            GuardMode::Exclusive | GuardMode::Write => {
                // The owner is cleared before the state is freed, so a thread that takes the lock
                // next is never overwritten.
                self.owner.store(0, Ordering::SeqCst);
                self.state.store(0, Ordering::SeqCst);
            }
            GuardMode::Read => {
                let me = self.address();
                READS.with(|r| {
                    let mut r = r.borrow_mut();
                    if let Some(at) = r.iter().rposition(|a| *a == me) {
                        r.remove(at);
                    }
                });
                self.state.fetch_sub(1, Ordering::SeqCst);
            }
        }
        if self.waiters.load(Ordering::SeqCst) > 0 {
            park::wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::executor::{DefaultExecutor, Executor};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    fn int(n: i64) -> Value { Value::Int(n) }

    fn as_int(v: Value) -> i64 {
        match v { Value::Int(n) => n, other => panic!("not an int: {}", other.type_name()) }
    }

    fn mutex(n: i64) -> Arc<LockCell> {
        Arc::new(LockCell::new(LockKind::Mutex, &int(n), 0).unwrap())
    }

    fn rwlock(n: i64) -> Arc<LockCell> {
        Arc::new(LockCell::new(LockKind::RwLock, &int(n), 0).unwrap())
    }

    #[test]
    fn a_lock_gives_back_what_it_was_given_and_what_is_stored() {
        let l = mutex(3);
        assert_eq!(as_int(l.load()), 3);
        l.store(&int(9), 0).unwrap();
        assert_eq!(as_int(l.load()), 9);
    }

    #[test]
    fn a_closure_cannot_go_in_and_a_failed_store_leaves_the_contents() {
        assert!(LockCell::new(LockKind::Mutex, &Value::Function(4), 0).is_err());
        let l = mutex(1);
        assert!(l.store(&Value::Function(4), 0).is_err());
        assert_eq!(as_int(l.load()), 1);
    }

    #[test]
    fn a_mutex_taken_twice_by_one_thread_is_an_error_not_a_hang() {
        let l = mutex(0);
        l.acquire(GuardMode::Exclusive).unwrap();
        let again = l.acquire(GuardMode::Exclusive).unwrap_err();
        assert!(again.contains("`Mutex` is already locked by this task"), "{again}");
        l.release(GuardMode::Exclusive);
        assert!(l.acquire(GuardMode::Exclusive).is_ok(), "free again once it is let go");
    }

    #[test]
    fn a_write_lock_taken_twice_is_an_error_and_so_is_a_mix_with_a_read_lock() {
        let l = rwlock(0);
        l.acquire(GuardMode::Write).unwrap();
        assert!(l.acquire(GuardMode::Write).unwrap_err().contains("already locked by this task"));
        assert!(l.acquire(GuardMode::Read).unwrap_err().contains("already write-locked by this task"));
        l.release(GuardMode::Write);

        l.acquire(GuardMode::Read).unwrap();
        assert!(l.acquire(GuardMode::Write).unwrap_err().contains("already read-locked by this task"));
        l.release(GuardMode::Read);
        assert!(l.acquire(GuardMode::Write).is_ok());
    }

    #[test]
    fn a_thread_may_read_lock_again_and_the_lock_is_free_after_every_hold_ends() {
        let l = rwlock(0);
        l.acquire(GuardMode::Read).unwrap();
        l.acquire(GuardMode::Read).unwrap();
        l.release(GuardMode::Read);
        // One hold is left: a writer on another thread would still have to wait.
        let other = Arc::clone(&l);
        let tried = thread::spawn(move || other.state.load(Ordering::SeqCst)).join().unwrap();
        assert_eq!(tried, 1);
        l.release(GuardMode::Read);
        assert_eq!(l.state.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_reader_may_read_again_while_a_writer_waits_for_it() {
        // The thread holds a read lock, a writer on another thread waits for it, and the thread reads
        // again. Without the exemption each would wait for the other.
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Read).unwrap();
        let (w, e2) = (Arc::clone(&l), exec.clone());
        let writer = thread::spawn(move || {
            park::attach(e2);
            w.acquire(GuardMode::Write).unwrap();
            w.release(GuardMode::Write);
            park::detach();
        });
        thread::sleep(Duration::from_millis(80));
        l.acquire(GuardMode::Read).expect("a thread that holds a read lock reads again");
        l.release(GuardMode::Read);
        l.release(GuardMode::Read);
        writer.join().unwrap();
        park::detach();
    }

    #[test]
    fn a_reader_waits_while_another_thread_holds_the_write_lock() {
        // A write lock is exclusive: a reader on another thread gets in only once it is let go.
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Write).unwrap();
        let in_now = Arc::new(AtomicBool::new(false));
        let (r, e2, flag) = (Arc::clone(&l), exec.clone(), Arc::clone(&in_now));
        let reader = thread::spawn(move || {
            park::attach(e2);
            r.acquire(GuardMode::Read).unwrap();
            flag.store(true, Ordering::SeqCst);
            r.release(GuardMode::Read);
            park::detach();
        });
        thread::sleep(Duration::from_millis(80));
        assert!(!in_now.load(Ordering::SeqCst), "a reader does not get in while a writer holds the lock");
        l.release(GuardMode::Write);
        reader.join().unwrap();
        assert!(in_now.load(Ordering::SeqCst), "and gets in once the writer lets go");
        park::detach();
    }

    #[test]
    fn readers_share_and_a_writer_waits_for_all_of_them() {
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Read).unwrap();
        let (a, e2) = (Arc::clone(&l), exec.clone());
        let reader = thread::spawn(move || {
            park::attach(e2);
            a.acquire(GuardMode::Read).expect("a second reader does not wait");
            a.release(GuardMode::Read);
            park::detach();
        });
        reader.join().unwrap();
        let (b, e3) = (Arc::clone(&l), exec.clone());
        let writer = thread::spawn(move || {
            park::attach(e3);
            b.acquire(GuardMode::Write).expect("the writer gets in once the reader lets go");
            b.store(&int(5), 0).unwrap();
            b.release(GuardMode::Write);
            park::detach();
        });
        thread::sleep(Duration::from_millis(60));
        assert!(!writer.is_finished(), "the writer waits for the reader");
        l.release(GuardMode::Read);
        writer.join().unwrap();
        park::detach();
        assert_eq!(as_int(l.load()), 5);
    }

    #[test]
    fn a_waiting_writer_holds_back_new_readers() {
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Read).unwrap();
        let (w, e2) = (Arc::clone(&l), exec.clone());
        let writer = thread::spawn(move || {
            park::attach(e2);
            w.acquire(GuardMode::Write).unwrap();
            w.release(GuardMode::Write);
            park::detach();
        });
        thread::sleep(Duration::from_millis(60));
        let (r, e3) = (Arc::clone(&l), exec.clone());
        let late_reader = thread::spawn(move || {
            park::attach(e3);
            r.acquire(GuardMode::Read).unwrap();
            r.release(GuardMode::Read);
            park::detach();
        });
        thread::sleep(Duration::from_millis(60));
        assert!(!late_reader.is_finished(), "a reader that comes after a waiting writer waits behind it");
        l.release(GuardMode::Read);
        writer.join().unwrap();
        late_reader.join().unwrap();
        park::detach();
    }

    #[test]
    fn a_parked_waiter_is_woken_when_the_mutex_is_let_go() {
        let l = mutex(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Exclusive).unwrap();
        let (o, e2) = (Arc::clone(&l), exec.clone());
        let t = thread::spawn(move || {
            park::attach(e2);
            o.acquire(GuardMode::Exclusive).unwrap();
            let n = as_int(o.load());
            o.store(&int(n + 7), 0).unwrap();
            o.release(GuardMode::Exclusive);
            park::detach();
        });
        thread::sleep(Duration::from_millis(60));
        assert!(!t.is_finished());
        l.release(GuardMode::Exclusive);
        t.join().unwrap();
        park::detach();
        assert_eq!(as_int(l.load()), 7);
    }

    #[test]
    fn many_threads_lose_no_update_under_the_lock() {
        let l = mutex(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let (c, e) = (Arc::clone(&l), exec.clone());
            handles.push(thread::spawn(move || {
                park::attach(e);
                for _ in 0..300 {
                    c.acquire(GuardMode::Exclusive).unwrap();
                    let n = as_int(c.load());
                    c.store(&int(n + 1), 0).unwrap();
                    c.release(GuardMode::Exclusive);
                }
                park::detach();
            }));
        }
        for h in handles { h.join().unwrap(); }
        assert_eq!(as_int(l.load()), 1200);
    }

    // ── AS5e part 2: try_acquire and acquire_until ──────────────────────────────────────────────

    #[test]
    fn try_acquire_takes_a_free_lock_and_refuses_a_held_one_without_waiting() {
        let l = mutex(0);
        assert!(l.try_acquire(GuardMode::Exclusive));
        assert!(!l.try_acquire(GuardMode::Exclusive), "this thread holds it: nothing to wait for, so no");
        l.release(GuardMode::Exclusive);
        assert!(l.try_acquire(GuardMode::Exclusive), "and it is free again once let go");
        l.release(GuardMode::Exclusive);
    }

    #[test]
    fn try_acquire_on_a_rwlock_shares_reads_and_keeps_a_writer_out() {
        let l = rwlock(0);
        assert!(l.try_acquire(GuardMode::Read));
        assert!(l.try_acquire(GuardMode::Read), "readers share");
        assert!(!l.try_acquire(GuardMode::Write), "a writer needs the readers gone");
        l.release(GuardMode::Read);
        l.release(GuardMode::Read);
        assert!(l.try_acquire(GuardMode::Write));
        assert!(!l.try_acquire(GuardMode::Read), "no reader while a writer holds it");
        assert!(!l.try_acquire(GuardMode::Write), "and no second writer");
        l.release(GuardMode::Write);
        assert!(l.try_acquire(GuardMode::Read), "a reader gets in once the writer is gone");
        l.release(GuardMode::Read);
    }

    #[test]
    fn try_read_is_refused_while_a_writer_waits_unless_this_thread_already_reads() {
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Read).unwrap();
        let (w, e2) = (Arc::clone(&l), exec.clone());
        let writer = thread::spawn(move || {
            park::attach(e2);
            w.acquire(GuardMode::Write).unwrap();
            w.release(GuardMode::Write);
            park::detach();
        });
        thread::sleep(Duration::from_millis(80));
        assert!(l.try_acquire(GuardMode::Read), "a thread that already reads may read again");
        l.release(GuardMode::Read);
        let other = Arc::clone(&l);
        let refused = thread::spawn(move || {
            let got = other.try_acquire(GuardMode::Read);
            if got {
                other.release(GuardMode::Read);
            }
            !got
        });
        assert!(refused.join().unwrap(), "a thread that does not is kept out so the writer is not starved");
        l.release(GuardMode::Read);
        writer.join().unwrap();
        park::detach();
    }

    #[test]
    fn a_timed_acquire_of_a_free_lock_succeeds_even_when_the_deadline_is_past() {
        let l = mutex(0);
        assert_eq!(l.acquire_until(GuardMode::Exclusive, Some(Instant::now())), Ok(true));
        l.release(GuardMode::Exclusive);
        let rw = rwlock(0);
        assert_eq!(rw.acquire_until(GuardMode::Write, Some(Instant::now())), Ok(true));
        rw.release(GuardMode::Write);
        assert_eq!(rw.acquire_until(GuardMode::Read, Some(Instant::now())), Ok(true));
        rw.release(GuardMode::Read);
    }

    #[test]
    fn a_timed_acquire_of_a_held_lock_waits_that_long_gives_up_and_leaves_the_lock_usable() {
        let l = mutex(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (h, e2) = (Arc::clone(&l), exec.clone());
        let holder = thread::spawn(move || {
            park::attach(e2);
            h.acquire(GuardMode::Exclusive).unwrap();
            ready_tx.send(()).unwrap();
            done_rx.recv().unwrap();
            h.release(GuardMode::Exclusive);
            park::detach();
        });
        ready_rx.recv().unwrap();
        let start = Instant::now();
        let got = l.acquire_until(GuardMode::Exclusive, Some(start + Duration::from_millis(50))).unwrap();
        assert!(!got, "the holder never lets go in time");
        assert!(start.elapsed() >= Duration::from_millis(50), "it waited as long as asked");
        assert_eq!(l.waiters.load(Ordering::SeqCst), 0, "a waiter that gave up is no longer counted");
        done_tx.send(()).unwrap();
        holder.join().unwrap();
        l.acquire(GuardMode::Exclusive).expect("and the lock works after a timeout");
        l.release(GuardMode::Exclusive);
        park::detach();
    }

    #[test]
    fn a_timed_acquire_takes_the_lock_when_it_is_let_go_in_time() {
        let l = mutex(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let (h, e2) = (Arc::clone(&l), exec.clone());
        let holder = thread::spawn(move || {
            park::attach(e2);
            h.acquire(GuardMode::Exclusive).unwrap();
            ready_tx.send(()).unwrap();
            thread::sleep(Duration::from_millis(40));
            h.release(GuardMode::Exclusive);
            park::detach();
        });
        ready_rx.recv().unwrap();
        let start = Instant::now();
        let got = l.acquire_until(GuardMode::Exclusive, Some(start + Duration::from_secs(30))).unwrap();
        let waited = start.elapsed();
        holder.join().unwrap();
        assert!(got, "the lock was let go long before the deadline");
        assert!(waited < Duration::from_secs(10), "and the wait ended at the release, not at the deadline");
        l.release(GuardMode::Exclusive);
        park::detach();
    }

    #[test]
    fn a_writer_that_times_out_stops_holding_readers_back() {
        // Readers wait behind a waiting writer. When the writer gives up they may go in, without any
        // other wake to rouse them.
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Read).unwrap();
        let (w, e2) = (Arc::clone(&l), exec.clone());
        let writer = thread::spawn(move || {
            park::attach(e2);
            let got = w.acquire_until(GuardMode::Write, Some(Instant::now() + Duration::from_millis(150))).unwrap();
            park::detach();
            got
        });
        thread::sleep(Duration::from_millis(40));
        let in_now = Arc::new(AtomicBool::new(false));
        let (r, e3, flag) = (Arc::clone(&l), exec.clone(), Arc::clone(&in_now));
        let reader = thread::spawn(move || {
            park::attach(e3);
            r.acquire(GuardMode::Read).unwrap();
            flag.store(true, Ordering::SeqCst);
            r.release(GuardMode::Read);
            park::detach();
        });
        thread::sleep(Duration::from_millis(40));
        assert!(!in_now.load(Ordering::SeqCst), "a reader is held back while a writer waits");
        assert!(!writer.join().unwrap(), "the writer times out: the main thread still reads");
        assert_eq!(l.writers_waiting.load(Ordering::SeqCst), 0, "a writer that gave up no longer counts");
        for _ in 0..500 {
            if in_now.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(in_now.load(Ordering::SeqCst), "the reader got in once the writer gave up");
        l.release(GuardMode::Read);
        reader.join().unwrap();
        park::detach();
    }

    #[test]
    fn a_timed_acquire_by_the_holder_is_the_same_error_as_a_plain_one() {
        let l = mutex(0);
        l.acquire(GuardMode::Exclusive).unwrap();
        let err = l.acquire_until(GuardMode::Exclusive, Some(Instant::now() + Duration::from_secs(5))).unwrap_err();
        assert!(err.contains("already locked by this task"), "{err}");
        l.release(GuardMode::Exclusive);

        let rw = rwlock(0);
        rw.acquire(GuardMode::Read).unwrap();
        let err = rw.acquire_until(GuardMode::Write, Some(Instant::now() + Duration::from_secs(5))).unwrap_err();
        assert!(err.contains("already read-locked by this task"), "{err}");
        rw.release(GuardMode::Read);
        rw.acquire(GuardMode::Write).unwrap();
        let err = rw.acquire_until(GuardMode::Read, Some(Instant::now() + Duration::from_secs(5))).unwrap_err();
        assert!(err.contains("already write-locked by this task"), "{err}");
        rw.release(GuardMode::Write);
    }

    #[test]
    fn a_timed_read_of_a_lock_that_a_writer_holds_gives_up_at_the_deadline() {
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (h, e2) = (Arc::clone(&l), exec.clone());
        let writer = thread::spawn(move || {
            park::attach(e2);
            h.acquire(GuardMode::Write).unwrap();
            ready_tx.send(()).unwrap();
            done_rx.recv().unwrap();
            h.release(GuardMode::Write);
            park::detach();
        });
        ready_rx.recv().unwrap();
        let start = Instant::now();
        let got = l.acquire_until(GuardMode::Read, Some(start + Duration::from_millis(50))).unwrap();
        assert!(!got, "the writer never lets go in time");
        assert!(start.elapsed() >= Duration::from_millis(50), "it waited as long as asked");
        assert_eq!(l.waiters.load(Ordering::SeqCst), 0, "a reader that gave up is no longer counted");
        done_tx.send(()).unwrap();
        writer.join().unwrap();
        l.acquire(GuardMode::Read).expect("and a read works after the timeout");
        l.release(GuardMode::Read);
        park::detach();
    }

    #[test]
    fn a_lock_taken_with_try_acquire_is_owned_so_the_same_thread_cannot_wait_for_it() {
        let l = mutex(0);
        assert!(l.try_acquire(GuardMode::Exclusive));
        let err = l.acquire(GuardMode::Exclusive).unwrap_err();
        assert!(err.contains("already locked by this task"), "{err}");
        l.release(GuardMode::Exclusive);

        let rw = rwlock(0);
        assert!(rw.try_acquire(GuardMode::Write));
        let err = rw.acquire(GuardMode::Read).unwrap_err();
        assert!(err.contains("already write-locked by this task"), "{err}");
        rw.release(GuardMode::Write);
    }

    // ── Cancellation (AS6) ──────────────────────────────────────────────────────

    #[test]
    fn a_cancelled_writer_leaves_the_queue_and_wakes_the_readers_it_held_back() {
        use crate::interpreter::cancel::support::{as_task, CountingExecutor};
        use crate::interpreter::cancel::{CancelToken, CANCELLED_MSG};
        let l = rwlock(0);
        let counting = CountingExecutor::new();
        let exec: Arc<dyn Executor> = counting.clone();
        park::attach(exec.clone());
        // This thread holds a read lock for the whole test.
        l.acquire(GuardMode::Read).unwrap();
        let token = CancelToken::new(None);
        let w = Arc::clone(&l);
        let writer = as_task(exec.clone(), token.clone(), move || w.acquire(GuardMode::Write));
        thread::sleep(Duration::from_millis(80));
        let r = Arc::clone(&l);
        let reader = as_task(exec.clone(), CancelToken::new(None), move || {
            r.acquire_until(GuardMode::Read, Some(Instant::now() + Duration::from_secs(3)))
        });
        thread::sleep(Duration::from_millis(80));
        assert!(!reader.is_finished(), "a reader waits behind a writer that waits");
        let before = counting.wakes();
        token.cancel();
        assert_eq!(writer.join().unwrap().unwrap_err(), CANCELLED_MSG);
        assert_eq!(reader.join().unwrap(), Ok(true), "the reader goes in once the writer has left the queue");
        assert!(
            counting.wakes() >= before + 2,
            "the writer woke the readers on its way out, besides the wake of the cancellation"
        );
        l.release(GuardMode::Read);
        park::detach();
    }

    #[test]
    fn a_cancelled_reader_stops_waiting_and_the_lock_is_whole_afterwards() {
        use crate::interpreter::cancel::support::as_task;
        use crate::interpreter::cancel::{CancelToken, CANCELLED_MSG};
        let l = rwlock(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Write).unwrap();
        let token = CancelToken::new(None);
        let r = Arc::clone(&l);
        let reader = as_task(exec.clone(), token.clone(), move || r.acquire(GuardMode::Read));
        thread::sleep(Duration::from_millis(80));
        assert!(!reader.is_finished());
        token.cancel();
        assert_eq!(reader.join().unwrap().unwrap_err(), CANCELLED_MSG);
        l.release(GuardMode::Write);
        assert!(l.try_acquire(GuardMode::Write), "nothing of the cancelled reader is left in the lock");
        l.release(GuardMode::Write);
        park::detach();
    }

    #[test]
    fn a_cancelled_mutex_waiter_stops_waiting_and_the_lock_is_whole_afterwards() {
        use crate::interpreter::cancel::support::as_task;
        use crate::interpreter::cancel::{CancelToken, CANCELLED_MSG};
        let l = mutex(0);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        l.acquire(GuardMode::Exclusive).unwrap();
        let token = CancelToken::new(None);
        let m = Arc::clone(&l);
        let waiter = as_task(exec.clone(), token.clone(), move || m.acquire(GuardMode::Exclusive));
        thread::sleep(Duration::from_millis(80));
        assert!(!waiter.is_finished());
        token.cancel();
        assert_eq!(waiter.join().unwrap().unwrap_err(), CANCELLED_MSG);
        l.release(GuardMode::Exclusive);
        assert!(l.try_acquire(GuardMode::Exclusive));
        l.release(GuardMode::Exclusive);
        park::detach();
    }
}
