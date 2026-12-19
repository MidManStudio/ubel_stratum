// src/interpreter/guard.rs
//! The guard of a `Mutex<T>` or `RwLock<T>` (docs/ASYNC_SYNC_DESIGN.md, AS5b).
//!
//! `m.lock()`, `rw.read()` and `rw.write()` take the lock and give a guard, a value of the thread that
//! took it: it is never copied to another thread (`send::encode` refuses it). The guard holds a private
//! copy of the contents, built when the lock was taken, and a program works on the copy:
//!
//! - `g.field`, `g.method(args)`, `g[i]` look through the guard to the copy, as they do through a
//!   `Unique<T>`, so a method that changes `self` changes the copy.
//! - `*g` is the whole copy (a deep copy, so that changing what was read does not change the
//!   contents), and `*g = v` replaces it.
//!
//! When the guard ends, by `using` (`interpreter/eval/stmt.rs`), a guard that may have changed the
//! contents puts the copy back, then the lock is let go. A panic that unwinds through the block
//! discards the changes instead, and there is no poisoning. A read guard never writes, and a write
//! through one is refused by the type checker and, for a program that got past it, here.
//!
//! `cv.wait(g)` (`Condvar`, AS5d) lets the lock go for as long as the task waits and takes it again
//! before it returns, so the guard has to be refreshed: what other tasks put in while the lock was
//! free is what the guard shows afterwards. The guard stays the same value throughout, so every
//! handle to it sees the new contents.
//!
//! A guard that is dropped without ever ending (the `using` that held it was left in a way that
//! skipped it) lets the lock go when its last copy is dropped, and discards what it changed, so a
//! lock is never held for good by a guard nobody can reach.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use super::condvar::CondvarCell;
use super::lock::{GuardMode, LockCell, LockKind};
use super::sync_prim::SyncObject;
use super::value::Value;

pub struct GuardCell {
    lock: Arc<SyncObject>,
    mode: GuardMode,
    /// False for the guard of a `try_*` or `*_timeout` call that did not get the lock.
    taken: bool,
    /// The private copy, or `None` once the guard has ended.
    contents: RefCell<Option<Value>>,
}

impl fmt::Debug for GuardCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.type_name())
    }
}

impl GuardCell {
    /// Take `lock` in `mode`, waiting through the executor while it is taken, and give the guard.
    pub fn acquire(lock: &Arc<SyncObject>, mode: GuardMode) -> Result<Rc<GuardCell>, String> {
        let cell = lock.lock_cell().expect("only a Mutex or a RwLock gives a guard");
        cell.acquire(mode)?;
        Ok(Self::taken(lock, mode))
    }

    /// `m.try_lock()`, `rw.try_read()` and `rw.try_write()` (AS5e part 2): the guard of the lock when it
    /// could be taken at once, and a guard that was not taken (`is_untaken`) when it could not.
    /// Nothing waits.
    pub fn try_acquire(lock: &Arc<SyncObject>, mode: GuardMode) -> Rc<GuardCell> {
        let cell = lock.lock_cell().expect("only a Mutex or a RwLock gives a guard");
        if cell.try_acquire(mode) { Self::taken(lock, mode) } else { Self::untaken(lock, mode) }
    }

    /// `m.lock_timeout(d)`, `rw.read_timeout(d)` and `rw.write_timeout(d)` (AS5e part 2): the guard
    /// when the lock was taken before `deadline`, a guard that was not taken when the time ran out
    /// first. A thread that holds the lock in a way that makes the wait endless gets the error of
    /// `acquire`.
    pub fn acquire_until(lock: &Arc<SyncObject>, mode: GuardMode, deadline: Instant) -> Result<Rc<GuardCell>, String> {
        let cell = lock.lock_cell().expect("only a Mutex or a RwLock gives a guard");
        Ok(if cell.acquire_until(mode, Some(deadline))? { Self::taken(lock, mode) } else { Self::untaken(lock, mode) })
    }

    /// The guard of a lock that this thread has just taken: a private copy of what it holds.
    fn taken(lock: &Arc<SyncObject>, mode: GuardMode) -> Rc<GuardCell> {
        let copy = lock.lock_cell().expect("only a Mutex or a RwLock gives a guard").load();
        Rc::new(GuardCell { lock: Arc::clone(lock), mode, taken: true, contents: RefCell::new(Some(copy)) })
    }

    /// The guard of a lock that could not be taken. It holds nothing, ends at once, and a `using`
    /// that binds it runs no body.
    fn untaken(lock: &Arc<SyncObject>, mode: GuardMode) -> Rc<GuardCell> {
        Rc::new(GuardCell { lock: Arc::clone(lock), mode, taken: false, contents: RefCell::new(None) })
    }

    /// Was this guard made by a `try_*` or `*_timeout` call that did not get the lock? A `using` that
    /// binds one skips its body.
    pub fn is_untaken(&self) -> bool {
        !self.taken
    }

    fn lock_cell(&self) -> &LockCell {
        self.lock.lock_cell().expect("a guard holds a Mutex or a RwLock")
    }

    pub fn mode(&self) -> GuardMode {
        self.mode
    }

    /// The name of the guard type, for `type_name` and messages.
    pub fn type_name(&self) -> &'static str {
        match (self.lock_cell().kind(), self.mode) {
            (LockKind::Mutex, _)             => "MutexGuard",
            (LockKind::AsyncMutex, _)        => "AsyncMutexGuard",
            (LockKind::RwLock, GuardMode::Read) => "RwLockReadGuard",
            (LockKind::RwLock, _)            => "RwLockWriteGuard",
        }
    }

    fn ended(&self) -> String {
        format!("this `{}` has ended: its `using` block is over", self.type_name())
    }

    /// The copy itself, for a field, an index or a method to look through to: what it shares with
    /// the copy (a list, a struct) is the copy.
    pub fn value(&self) -> Result<Value, String> {
        self.contents.borrow().clone().ok_or_else(|| self.ended())
    }

    /// `*g`: the whole copy, as a value of its own.
    pub fn snapshot(&self) -> Result<Value, String> {
        self.contents.borrow().as_ref().map(Value::deep_clone).ok_or_else(|| self.ended())
    }

    /// Can a field or an element of the copy be changed through this guard?
    pub fn check_writable(&self) -> Result<(), String> {
        if self.mode == GuardMode::Read {
            return Err(format!("cannot write through a `{}`: a read guard only reads", self.type_name()));
        }
        if self.contents.borrow().is_none() { Err(self.ended()) } else { Ok(()) }
    }

    /// `*g = v`.
    pub fn assign(&self, v: Value) -> Result<(), String> {
        self.check_writable()?;
        *self.contents.borrow_mut() = Some(v);
        Ok(())
    }

    /// End the guard: put the copy back when it may have changed the contents and `discard` is not
    /// set, then let the lock go. The lock is let go whatever happens, and a guard that has ended
    /// already does nothing.
    pub fn release(&self, discard: bool, declared_functions: usize) -> Result<(), String> {
        let Some(copy) = self.contents.borrow_mut().take() else { return Ok(()); };
        let cell = self.lock_cell();
        let stored = if self.mode.writes() && !discard {
            cell.store(&copy, declared_functions).map_err(|e| {
                format!(
                    "{}: the changes were not kept",
                    e.replace("cannot be sent to another task", &format!("cannot be kept in a `{}`", cell.kind().name()))
                )
            })
        } else {
            Ok(())
        };
        cell.release(self.mode);
        stored
    }
}

impl GuardCell {
    /// `cv.wait(g)`: put the copy back, let the lock go, wait through the executor until `cv` releases
    /// this task, take the lock again, and refresh the copy from the contents as they are now.
    ///
    /// Only a `MutexGuard` can wait: the lock of a read or write guard of a `RwLock` is not one that a
    /// condition is kept under. When the copy cannot be put back, nothing has changed: the guard still
    /// holds the lock and the program carries on as with any other failed call.
    pub fn wait_on(&self, cv: &CondvarCell, declared_functions: usize) -> Result<(), String> {
        self.wait_on_until(cv, declared_functions, None).map(|_| ())
    }

    /// `cv.wait_timeout(g, d)`: `wait_on` that gives up at `deadline`. `true` when a notification
    /// released this task, `false` when the time ran out first. The lock is taken again and the guard
    /// is refreshed either way, so after a timeout the guard shows the contents as they are then.
    pub fn wait_on_until(
        &self,
        cv: &CondvarCell,
        declared_functions: usize,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, String> {
        if self.mode != GuardMode::Exclusive {
            return Err(format!("a `Condvar` waits with a `MutexGuard`, got a `{}`", self.type_name()));
        }
        let copy = self.contents.borrow().clone().ok_or_else(|| self.ended())?;
        let cell = self.lock_cell();
        cell.store(&copy, declared_functions).map_err(|e| {
            format!(
                "{}: the changes were not kept",
                e.replace("cannot be sent to another task", &format!("cannot be kept in a `{}`", cell.kind().name()))
            )
        })?;
        // The waiter joins the queue while the lock is held, so a notification sent the moment the
        // lock is free is not missed.
        let waiter = cv.register();
        // Between letting the lock go and taking it again the guard holds nothing, so that a drop in
        // that time lets nothing go twice.
        *self.contents.borrow_mut() = None;
        cell.release(self.mode);
        let waited = match deadline {
            Some(deadline) => cv.park_until_deadline(&waiter, deadline),
            None => cv.park(&waiter).map(|_| true),
        };
        // Cancelled or not, the lock is taken again before the guard is used or ends, so a task that
        // is cancelled in the middle of a wait unwinds holding what its `using` will let go.
        let relock = {
            let _keep = super::cancel::suppress();
            cell.acquire(self.mode)
        };
        relock?;
        *self.contents.borrow_mut() = Some(cell.load());
        Ok(waited?)
    }
}

impl Drop for GuardCell {
    fn drop(&mut self) {
        // Nobody can reach the guard any more: let the lock go, and keep nothing it changed.
        if self.contents.get_mut().take().is_some() {
            self.lock_cell().release(self.mode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell as Cell;

    fn mutex(v: Value) -> Arc<SyncObject> {
        Arc::new(SyncObject::Mutex(LockCell::new(LockKind::Mutex, &v, 0).unwrap()))
    }

    fn rwlock(v: Value) -> Arc<SyncObject> {
        Arc::new(SyncObject::RwLock(LockCell::new(LockKind::RwLock, &v, 0).unwrap()))
    }

    fn as_int(v: Value) -> i64 {
        match v { Value::Int(n) => n, other => panic!("not an int: {}", other.type_name()) }
    }

    fn list(items: Vec<Value>) -> Value {
        Value::List(Rc::new(Cell::new(items)))
    }

    #[test]
    fn a_guard_holds_a_copy_and_the_contents_follow_it_when_it_ends() {
        let m = mutex(Value::Int(1));
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        assert_eq!(as_int(g.value().unwrap()), 1);
        g.assign(Value::Int(5)).unwrap();
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 1, "the contents are not touched until it ends");
        g.release(false, 0).unwrap();
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 5);
    }

    #[test]
    fn a_discarded_guard_keeps_nothing_and_lets_the_lock_go() {
        let m = mutex(Value::Int(1));
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        g.assign(Value::Int(99)).unwrap();
        g.release(true, 0).unwrap();
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 1);
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok(), "the lock is free");
    }

    #[test]
    fn a_guard_that_has_ended_refuses_to_be_used_and_ends_only_once() {
        let m = mutex(Value::Int(1));
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        g.release(false, 0).unwrap();
        assert!(g.value().unwrap_err().contains("has ended"));
        assert!(g.snapshot().is_err());
        assert!(g.assign(Value::Int(2)).unwrap_err().contains("has ended"));
        assert!(g.release(false, 0).is_ok(), "a second end does nothing");
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok(), "and does not let the lock go twice");
    }

    #[test]
    fn a_read_guard_does_not_write_and_refuses_to() {
        let rw = rwlock(Value::Int(3));
        let g = GuardCell::acquire(&rw, GuardMode::Read).unwrap();
        assert_eq!(g.type_name(), "RwLockReadGuard");
        let err = g.assign(Value::Int(4)).unwrap_err();
        assert!(err.contains("cannot write through a `RwLockReadGuard`"), "{err}");
        assert!(g.check_writable().is_err());
        g.release(false, 0).unwrap();
        assert_eq!(as_int(rw.lock_cell().unwrap().load()), 3);
    }

    #[test]
    fn the_guard_types_are_named_as_the_program_names_them() {
        let m = mutex(Value::Int(0));
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        assert_eq!(g.type_name(), "MutexGuard");
        let rw = rwlock(Value::Int(0));
        let w = GuardCell::acquire(&rw, GuardMode::Write).unwrap();
        assert_eq!(w.type_name(), "RwLockWriteGuard");
    }

    #[test]
    fn what_is_read_with_star_is_a_copy_and_what_a_field_reaches_is_the_copy() {
        let m = mutex(list(vec![Value::Int(1)]));
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        let whole = g.snapshot().unwrap();
        if let Value::List(rc) = &whole { rc.borrow_mut().push(Value::Int(2)); }
        match g.value().unwrap() {
            Value::List(rc) => assert_eq!(rc.borrow().len(), 1, "changing the deep copy leaves the guard's copy"),
            _ => panic!("a list went in"),
        }
        if let Value::List(rc) = g.value().unwrap() { rc.borrow_mut().push(Value::Int(3)); }
        g.release(false, 0).unwrap();
        match m.lock_cell().unwrap().load() {
            Value::List(rc) => assert_eq!(rc.borrow().len(), 2, "a change to the copy itself is kept"),
            _ => panic!("a list went in"),
        }
    }

    #[test]
    fn a_failed_write_back_still_lets_the_lock_go_and_keeps_the_old_contents() {
        let m = mutex(Value::Int(1));
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        g.assign(Value::Function(8)).unwrap();
        let err = g.release(false, 0).unwrap_err();
        assert!(err.contains("cannot be kept in a `Mutex`"), "{err}");
        assert!(err.contains("the changes were not kept"), "{err}");
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 1);
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok());
    }

    #[test]
    fn a_guard_that_is_dropped_without_ending_lets_the_lock_go_and_keeps_nothing() {
        let m = mutex(Value::Int(1));
        {
            let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
            g.assign(Value::Int(50)).unwrap();
        }
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 1);
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok());
    }

    use crate::interpreter::executor::{DefaultExecutor, Executor};
    use crate::interpreter::park;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn a_wait_puts_the_copy_back_lets_the_lock_go_and_refreshes_the_guard() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let m = mutex(Value::Int(0));
        let cv = Arc::new(CondvarCell::new());
        let holding = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (exec, m, cv, holding) = (exec.clone(), m.clone(), cv.clone(), holding.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
                g.assign(Value::Int(1)).unwrap();
                holding.store(true, Ordering::SeqCst);
                g.wait_on(&cv, 0).unwrap();
                // What the other task put in while the lock was free.
                let seen = as_int(g.value().unwrap());
                g.release(false, 0).unwrap();
                park::detach();
                seen
            })
        };
        park::attach(exec);
        while !holding.load(Ordering::SeqCst) { std::thread::yield_now(); }
        // This blocks until the waiter lets the lock go inside `wait_on`.
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        assert_eq!(as_int(g.value().unwrap()), 1, "the waiter's change was put back before it waited");
        g.assign(Value::Int(2)).unwrap();
        g.release(false, 0).unwrap();
        cv.notify_one();
        park::detach();
        assert_eq!(waiter.join().unwrap(), 2, "the guard shows what the other task left");
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 2);
    }

    #[test]
    fn a_wait_does_not_return_until_it_is_notified() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let m = mutex(Value::Int(0));
        let cv = Arc::new(CondvarCell::new());
        let waiter = {
            let (exec, m, cv) = (exec.clone(), m.clone(), cv.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
                g.wait_on(&cv, 0).unwrap();
                g.release(false, 0).unwrap();
                park::detach();
            })
        };
        std::thread::sleep(Duration::from_millis(80));
        assert!(!waiter.is_finished(), "nobody notified");
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok(), "the lock is free while the task waits");
        park::attach(exec);
        cv.notify_all();
        park::detach();
        waiter.join().unwrap();
    }

    #[test]
    fn after_a_wait_the_lock_is_held_again_until_the_guard_ends() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let m = mutex(Value::Int(0));
        let cv = Arc::new(CondvarCell::new());
        let holding = Arc::new(AtomicBool::new(false));
        let resumed = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (exec, m, cv) = (exec.clone(), m.clone(), cv.clone());
            let (holding, resumed, ended) = (holding.clone(), resumed.clone(), ended.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
                holding.store(true, Ordering::SeqCst);
                g.wait_on(&cv, 0).unwrap();
                resumed.store(true, Ordering::SeqCst);
                // Keep the lock for a while: nobody else may take it before the guard ends.
                std::thread::sleep(Duration::from_millis(80));
                ended.store(true, Ordering::SeqCst);
                g.release(false, 0).unwrap();
                park::detach();
            })
        };
        park::attach(exec);
        while !holding.load(Ordering::SeqCst) { std::thread::yield_now(); }
        // Blocks until the waiter lets the lock go, which is after it took its ticket.
        let first = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        first.release(false, 0).unwrap();
        cv.notify_one();
        while !resumed.load(Ordering::SeqCst) { std::thread::yield_now(); }
        let second = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        assert!(ended.load(Ordering::SeqCst), "the lock was taken again by the waiter and kept until its guard ended");
        second.release(false, 0).unwrap();
        park::detach();
        waiter.join().unwrap();
    }

    #[test]
    fn a_timed_wait_that_runs_out_takes_the_lock_again_and_shows_what_was_left_meanwhile() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let m = mutex(Value::Int(0));
        let cv = Arc::new(CondvarCell::new());
        let holding = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (exec, m, cv, holding) = (exec.clone(), m.clone(), cv.clone(), holding.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
                g.assign(Value::Int(1)).unwrap();
                holding.store(true, Ordering::SeqCst);
                let deadline = std::time::Instant::now() + Duration::from_millis(120);
                let notified = g.wait_on_until(&cv, 0, Some(deadline)).unwrap();
                let seen = as_int(g.value().unwrap());
                g.release(false, 0).unwrap();
                park::detach();
                (notified, seen)
            })
        };
        park::attach(exec);
        while !holding.load(Ordering::SeqCst) { std::thread::yield_now(); }
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        assert_eq!(as_int(g.value().unwrap()), 1, "the change made before the wait was put back");
        g.assign(Value::Int(2)).unwrap();
        g.release(false, 0).unwrap();
        park::detach();
        let (notified, seen) = waiter.join().unwrap();
        assert!(!notified, "nobody notified, so the time ran out");
        assert_eq!(seen, 2, "the guard shows the contents as they were when the time ran out");
        assert_eq!(cv.waiting(), 0, "the waiter that gave up left the queue");
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok(), "the lock was let go when the guard ended");
    }

    #[test]
    fn a_timed_wait_that_is_notified_in_time_says_so() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let m = mutex(Value::Int(0));
        let cv = Arc::new(CondvarCell::new());
        let holding = Arc::new(AtomicBool::new(false));
        let began = std::time::Instant::now();
        let waiter = {
            let (exec, m, cv, holding) = (exec.clone(), m.clone(), cv.clone(), holding.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
                holding.store(true, Ordering::SeqCst);
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                let notified = g.wait_on_until(&cv, 0, Some(deadline)).unwrap();
                g.release(false, 0).unwrap();
                park::detach();
                notified
            })
        };
        park::attach(exec);
        while !holding.load(Ordering::SeqCst) { std::thread::yield_now(); }
        // Blocks until the waiter has queued and let the lock go, so the notification is not early.
        GuardCell::acquire(&m, GuardMode::Exclusive).unwrap().release(false, 0).unwrap();
        cv.notify_one();
        park::detach();
        assert!(waiter.join().unwrap());
        assert!(began.elapsed() < Duration::from_secs(10), "it ended at the notification, not at its 30 second deadline");
    }

    #[test]
    fn only_a_mutex_guard_can_wait_and_a_read_or_write_guard_keeps_its_lock() {
        let rw = rwlock(Value::Int(3));
        let cv = CondvarCell::new();
        let w = GuardCell::acquire(&rw, GuardMode::Write).unwrap();
        let err = w.wait_on(&cv, 0).unwrap_err();
        assert!(err.contains("waits with a `MutexGuard`"), "{err}");
        assert!(err.contains("RwLockWriteGuard"), "{err}");
        assert_eq!(cv.waiting(), 0, "it did not join the queue");
        w.release(false, 0).unwrap();
        let r = GuardCell::acquire(&rw, GuardMode::Read).unwrap();
        assert!(r.wait_on(&cv, 0).unwrap_err().contains("RwLockReadGuard"));
    }

    #[test]
    fn a_guard_that_has_ended_cannot_wait() {
        let m = mutex(Value::Int(1));
        let cv = CondvarCell::new();
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        g.release(false, 0).unwrap();
        assert!(g.wait_on(&cv, 0).unwrap_err().contains("has ended"));
        assert_eq!(cv.waiting(), 0);
    }

    #[test]
    fn a_wait_whose_copy_cannot_be_kept_fails_and_the_guard_still_holds_the_lock() {
        let m = mutex(Value::Int(1));
        let cv = CondvarCell::new();
        let g = GuardCell::acquire(&m, GuardMode::Exclusive).unwrap();
        g.assign(Value::Function(8)).unwrap();
        let err = g.wait_on(&cv, 0).unwrap_err();
        assert!(err.contains("cannot be kept in a `Mutex`"), "{err}");
        assert_eq!(cv.waiting(), 0, "it did not join the queue");
        // Still held: the guard ends in the usual way, and only then is the lock free.
        g.release(true, 0).unwrap();
        assert!(GuardCell::acquire(&m, GuardMode::Exclusive).is_ok());
        assert_eq!(as_int(m.lock_cell().unwrap().load()), 1);
    }

    #[test]
    fn a_dropped_read_guard_lets_its_read_go() {
        let rw = rwlock(Value::Int(1));
        drop(GuardCell::acquire(&rw, GuardMode::Read).unwrap());
        assert!(GuardCell::acquire(&rw, GuardMode::Write).is_ok(), "no reader is left");
    }

    // ── AS5e part 2: guards that were not taken, and the guard of an AsyncMutex ────────────────

    fn async_mutex(v: Value) -> Arc<SyncObject> {
        Arc::new(SyncObject::AsyncMutex(LockCell::new(LockKind::AsyncMutex, &v, 0).unwrap()))
    }

    #[test]
    fn the_guard_of_an_async_mutex_names_itself() {
        let l = async_mutex(Value::Int(1));
        let g = GuardCell::acquire(&l, GuardMode::Exclusive).unwrap();
        assert_eq!(g.type_name(), "AsyncMutexGuard");
        assert!(!g.is_untaken());
    }

    #[test]
    fn a_try_acquire_of_a_held_lock_gives_a_guard_that_was_not_taken_and_that_holds_nothing() {
        let l = mutex(Value::Int(1));
        let held = GuardCell::acquire(&l, GuardMode::Exclusive).unwrap();
        let none = GuardCell::try_acquire(&l, GuardMode::Exclusive);
        assert!(none.is_untaken());
        assert!(none.snapshot().is_err(), "there is nothing in a guard that was not taken");
        // Letting such a guard go must not let go of the lock that somebody else holds.
        drop(none);
        assert!(GuardCell::try_acquire(&l, GuardMode::Exclusive).is_untaken(), "the lock is still held");
        drop(held);
        let got = GuardCell::try_acquire(&l, GuardMode::Exclusive);
        assert!(!got.is_untaken(), "and free once its holder lets go");
    }

    #[test]
    fn a_timed_acquire_of_a_free_lock_gives_a_taken_guard_and_keeps_the_lock_held() {
        let l = mutex(Value::Int(1));
        let g = GuardCell::acquire_until(&l, GuardMode::Exclusive, Instant::now()).unwrap();
        assert!(!g.is_untaken());
        assert!(GuardCell::try_acquire(&l, GuardMode::Exclusive).is_untaken(), "the timed guard holds the lock");
        drop(g);
        assert!(!GuardCell::try_acquire(&l, GuardMode::Exclusive).is_untaken());
    }

    // ── Cancellation (AS6) ──────────────────────────────────────────────────────

    #[test]
    fn a_task_cancelled_in_a_wait_takes_its_lock_again_even_when_the_lock_is_busy() {
        use crate::interpreter::cancel::support::as_task;
        use crate::interpreter::cancel::{CancelToken, CANCELLED_MSG};
        use crate::interpreter::executor::{DefaultExecutor, Executor};
        let lock = mutex(Value::Int(0));
        let cv = Arc::new(CondvarCell::new());
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let token = CancelToken::new(None);
        let (l2, cv2) = (Arc::clone(&lock), Arc::clone(&cv));
        let waiter = as_task(exec.clone(), token.clone(), move || {
            let g = GuardCell::acquire(&l2, GuardMode::Exclusive).unwrap();
            g.wait_on(&cv2, 0)
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        // The waiter has let the lock go. This thread takes it while the waiter is cancelled.
        crate::interpreter::park::attach(exec.clone());
        let held = GuardCell::acquire(&lock, GuardMode::Exclusive).unwrap();
        token.cancel();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!waiter.is_finished(), "a cancelled wait still waits for its lock before it unwinds");
        drop(held);
        assert_eq!(waiter.join().unwrap().unwrap_err(), CANCELLED_MSG);
        crate::interpreter::park::detach();
    }
}
