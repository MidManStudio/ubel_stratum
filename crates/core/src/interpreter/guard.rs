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
//! A guard that is dropped without ever ending (the `using` that held it was left in a way that
//! skipped it) lets the lock go when its last copy is dropped, and discards what it changed, so a
//! lock is never held for good by a guard nobody can reach.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use super::lock::{GuardMode, LockCell, LockKind};
use super::sync_prim::SyncObject;
use super::value::Value;

pub struct GuardCell {
    lock: Arc<SyncObject>,
    mode: GuardMode,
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
        let copy = cell.load();
        Ok(Rc::new(GuardCell { lock: Arc::clone(lock), mode, contents: RefCell::new(Some(copy)) }))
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

    #[test]
    fn a_dropped_read_guard_lets_its_read_go() {
        let rw = rwlock(Value::Int(1));
        drop(GuardCell::acquire(&rw, GuardMode::Read).unwrap());
        assert!(GuardCell::acquire(&rw, GuardMode::Write).is_ok(), "no reader is left");
    }

}
