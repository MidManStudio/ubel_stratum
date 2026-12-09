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
}

impl LockKind {
    pub fn name(self) -> &'static str {
        match self {
            LockKind::Mutex  => "Mutex",
            LockKind::RwLock => "RwLock",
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
                if mode == GuardMode::Write {
                    self.writers_waiting.fetch_add(1, Ordering::SeqCst);
                }
                loop {
                    if self.state.compare_exchange(0, if mode == GuardMode::Write { -1 } else { 1 }, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        self.owner.store(me, Ordering::SeqCst);
                        if mode == GuardMode::Write {
                            self.writers_waiting.fetch_sub(1, Ordering::SeqCst);
                        }
                        return Ok(());
                    }
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    park::park_until(&|| self.state.load(Ordering::SeqCst) == 0);
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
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
                        return Ok(());
                    }
                    self.waiters.fetch_add(1, Ordering::SeqCst);
                    park::park_until(&|| {
                        self.state.load(Ordering::SeqCst) >= 0
                            && (already || self.writers_waiting.load(Ordering::SeqCst) == 0)
                    });
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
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
}
