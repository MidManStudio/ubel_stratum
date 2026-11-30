// src/interpreter/sync_cell.rs
//! The thread-safe backing of `SyncShared<T>` (docs/ASYNC_SYNC_DESIGN.md, AS4c).
//!
//! The values of one interpreter are built of `Rc`, so they cannot be shared between threads. A
//! `SyncShared` keeps what it holds in the same plain form that a value takes when it crosses to
//! a task (`Sent`), behind a lock. Every access takes the lock, builds a private copy of the
//! contents in the interpreter that asks, does its work on the copy, puts the copy back (when the
//! work may have changed it) and lets the lock go. No `Rc` is ever shared between two threads, and
//! a read always gives a copy.
//!
//! A task that already holds the lock and reaches the same cell again would wait for itself. That
//! is reported instead (`SyncCell::lock`): the cell remembers which thread holds it.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::send::{self, Sent};
use super::value::Value;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// A number for this thread that is never 0, so that `0` can mean "no holder".
    static TOKEN: u64 = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
}

fn this_thread() -> u64 {
    TOKEN.with(|t| *t)
}

/// What a `SyncShared` holds, and the lock that guards it. Shared between threads by `Arc`.
pub struct SyncCell {
    slot:  Mutex<Sent>,
    /// The thread that holds the lock, or 0.
    owner: AtomicU64,
}

impl fmt::Debug for SyncCell {
    // The contents are behind the lock, and a debug print must never wait for it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SyncCell")
    }
}

/// The lock of a `SyncCell`, held. Dropping it lets the lock go.
pub struct SyncGuard<'a> {
    cell: &'a SyncCell,
    sent: MutexGuard<'a, Sent>,
}

impl SyncCell {
    /// A cell holding `value`. `declared_functions` is as for `send::encode`. Fails when the value
    /// is not plain data (a closure, a `Shared`, a task, a pool).
    pub fn new(value: &Value, declared_functions: usize) -> Result<Arc<SyncCell>, String> {
        let sent = send::encode(std::slice::from_ref(value), declared_functions)?;
        Ok(Arc::new(SyncCell { slot: Mutex::new(sent), owner: AtomicU64::new(0) }))
    }

    /// Take the lock, waiting for another thread that holds it. A thread that holds it already
    /// gets an error instead, because waiting would never end.
    pub fn lock(&self) -> Result<SyncGuard<'_>, String> {
        let me = this_thread();
        if self.owner.load(Ordering::Acquire) == me {
            return Err(
                "this `SyncShared` is already locked by this task: code that runs under its lock \
                 (a method, an `update` closure, an operator) reached the same handle again"
                    .to_string(),
            );
        }
        // A panic cannot leave the contents half written: they are replaced as a whole, so a
        // poisoned lock is taken as it is.
        let sent = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        self.owner.store(me, Ordering::Release);
        Ok(SyncGuard { cell: self, sent })
    }

    /// A copy of the contents, or `None` when this thread holds the lock (a print inside the lock
    /// must not wait for itself).
    pub fn snapshot(&self) -> Option<Value> {
        self.lock().ok().map(|g| g.load())
    }
}

impl SyncGuard<'_> {
    /// A private copy of the contents, built in the interpreter that calls this.
    pub fn load(&self) -> Value {
        self.sent
            .decode_cloned()
            .into_iter()
            .next()
            .expect("a cell always holds one value")
    }

    /// Replace the contents with a copy of `value`. When the value cannot be copied the contents
    /// stay as they were.
    pub fn put(&mut self, value: &Value, declared_functions: usize) -> Result<(), String> {
        let sent = send::encode(std::slice::from_ref(value), declared_functions)?;
        *self.sent = sent;
        Ok(())
    }
}

impl Drop for SyncGuard<'_> {
    // Runs before the fields are dropped, so the owner is cleared while the lock is still held.
    fn drop(&mut self) {
        self.cell.owner.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn int(n: i64) -> Value {
        Value::Int(n)
    }

    fn as_int(v: &Value) -> i64 {
        match v {
            Value::Int(n) => *n,
            other => panic!("not an int: {}", other.type_name()),
        }
    }

    #[test]
    fn a_cell_gives_back_what_it_was_given() {
        let cell = SyncCell::new(&int(41), 0).unwrap();
        assert_eq!(as_int(&cell.lock().unwrap().load()), 41);
    }

    #[test]
    fn put_replaces_the_contents() {
        let cell = SyncCell::new(&int(1), 0).unwrap();
        cell.lock().unwrap().put(&int(2), 0).unwrap();
        assert_eq!(as_int(&cell.lock().unwrap().load()), 2);
    }

    #[test]
    fn a_failed_put_leaves_the_contents() {
        let cell = SyncCell::new(&int(1), 0).unwrap();
        let closure = Value::Function(5);
        assert!(cell.lock().unwrap().put(&closure, 0).is_err());
        assert_eq!(as_int(&cell.lock().unwrap().load()), 1);
    }

    #[test]
    fn a_closure_cannot_go_in() {
        assert!(SyncCell::new(&Value::Function(5), 0).is_err());
        assert!(SyncCell::new(&Value::Function(5), 10).is_ok());
    }

    #[test]
    fn locking_twice_on_one_thread_is_an_error_not_a_hang() {
        let cell = SyncCell::new(&int(1), 0).unwrap();
        let first = cell.lock().unwrap();
        let second = cell.lock();
        assert!(second.is_err());
        assert!(second.err().unwrap().contains("already locked by this task"));
        drop(first);
        assert!(cell.lock().is_ok(), "the lock is free again once the guard is dropped");
    }

    #[test]
    fn snapshot_is_none_while_this_thread_holds_the_lock() {
        let cell = SyncCell::new(&int(7), 0).unwrap();
        assert_eq!(as_int(&cell.snapshot().unwrap()), 7);
        let guard = cell.lock().unwrap();
        assert!(cell.snapshot().is_none());
        drop(guard);
        assert!(cell.snapshot().is_some());
    }

    #[test]
    fn another_thread_waits_for_the_lock_and_then_sees_the_write() {
        let cell = SyncCell::new(&int(0), 0).unwrap();
        let held = cell.lock().unwrap();
        let other = Arc::clone(&cell);
        let handle = thread::spawn(move || {
            let mut g = other.lock().expect("another thread may wait for the lock");
            let n = as_int(&g.load());
            g.put(&int(n + 10), 0).unwrap();
        });
        // Give the other thread time to reach the lock, then release it.
        thread::sleep(std::time::Duration::from_millis(50));
        assert!(!handle.is_finished(), "the other thread is still waiting");
        drop(held);
        handle.join().unwrap();
        assert_eq!(as_int(&cell.lock().unwrap().load()), 10);
    }

    #[test]
    fn many_threads_lose_no_update() {
        let cell = SyncCell::new(&int(0), 0).unwrap();
        let mut handles = Vec::new();
        for _ in 0..4 {
            let c = Arc::clone(&cell);
            handles.push(thread::spawn(move || {
                for _ in 0..200 {
                    let mut g = c.lock().unwrap();
                    let n = as_int(&g.load());
                    g.put(&int(n + 1), 0).unwrap();
                }
            }));
        }
        for h in handles { h.join().unwrap(); }
        assert_eq!(as_int(&cell.lock().unwrap().load()), 800);
    }

    #[test]
    fn a_copy_taken_out_does_not_alias_the_contents() {
        let list = Value::List(std::rc::Rc::new(std::cell::RefCell::new(vec![int(1)])));
        let cell = SyncCell::new(&list, 0).unwrap();
        let copy = cell.lock().unwrap().load();
        if let Value::List(rc) = &copy { rc.borrow_mut().push(int(2)); }
        let again = cell.lock().unwrap().load();
        match again {
            Value::List(rc) => assert_eq!(rc.borrow().len(), 1, "changing the copy leaves the cell alone"),
            _ => panic!("a list went in"),
        }
    }
}
