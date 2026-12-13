// src/interpreter/park.rs
//! Waiting through the executor (docs/ASYNC_SYNC_DESIGN.md, AS5a).
//!
//! Every blocking operation of the language, a lock, later a channel or a barrier, waits through the
//! executor of the run (`Executor::park_until`), never on the operating system directly. A host that
//! schedules fibers can then park a fiber and run another on the thread, and a host that owns its
//! threads keeps control of them.
//!
//! The code that blocks (a lock taken while a value is read, say) has no interpreter in reach, so
//! the executor of the run is attached to each thread that runs Ubel code, when the thread starts:
//! the workers and the thread that runs `main`. A thread with none attached (a program that spawns
//! nothing, a plain test) waits by yielding, which is right because nothing else can hold what it
//! waits for.
//!
//! # The protocol
//!
//! A waiter registers itself in the counter of the object it waits on, then calls
//! [`park_until`] with a condition that reads atomics only. Whoever changes the state the condition
//! looks at calls [`wake`] after the change, and only when the counter says someone waits. The
//! counter is raised before the condition is looked at and the state is changed before the counter
//! is read, so one of the two always sees the other.

use std::cell::RefCell;
use std::sync::Arc;

use super::executor::Executor;

thread_local! {
    static EXECUTOR: RefCell<Option<Arc<dyn Executor>>> = const { RefCell::new(None) };
}

/// Make `executor` the one this thread waits through, until [`detach`].
pub fn attach(executor: Arc<dyn Executor>) {
    EXECUTOR.with(|e| *e.borrow_mut() = Some(executor));
}

/// Forget the executor of this thread, which may be one the host keeps.
pub fn detach() {
    EXECUTOR.with(|e| *e.borrow_mut() = None);
}

fn current() -> Option<Arc<dyn Executor>> {
    EXECUTOR.with(|e| e.borrow().clone())
}

/// Wait until `ready()` holds. `ready` must take no lock and only read atomics, as
/// `Executor::park_until` requires.
pub fn park_until(ready: &dyn Fn() -> bool) {
    match current() {
        Some(exec) => exec.park_until(ready),
        None => {
            while !ready() {
                std::thread::yield_now();
            }
        }
    }
}

/// Like [`park_until`], but gives up at `deadline`: `true` when `ready()` held, `false` when the time
/// ran out first. A thread with no executor polls, as `park_until` does.
pub fn park_until_deadline(ready: &dyn Fn() -> bool, deadline: std::time::Instant) -> bool {
    match current() {
        Some(exec) => exec.park_until_deadline(ready, deadline),
        None => loop {
            if ready() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        },
    }
}

/// Tell the waiters of this thread's executor that something they wait on has changed. Call it
/// after the change, and never while holding a lock that a `ready` condition takes.
pub fn wake() {
    if let Some(exec) = current() {
        exec.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::executor::DefaultExecutor;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn a_timed_wait_without_an_executor_polls_and_gives_up_at_the_deadline() {
        let started = std::time::Instant::now();
        assert!(!park_until_deadline(&|| false, started + Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(30));
        assert!(park_until_deadline(&|| true, started));
    }

    #[test]
    fn a_timed_wait_through_an_executor_gives_up_at_the_deadline() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        attach(exec);
        let started = std::time::Instant::now();
        assert!(!park_until_deadline(&|| false, started + Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(30));
        detach();
    }

    #[test]
    fn without_an_executor_a_wait_polls_the_condition() {
        let flag = Arc::new(AtomicBool::new(false));
        let setter = {
            let flag = flag.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                flag.store(true, Ordering::SeqCst);
            })
        };
        park_until(&|| flag.load(Ordering::SeqCst));
        setter.join().unwrap();
    }

    #[test]
    fn with_an_executor_a_wait_goes_through_it_and_a_wake_releases_it() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let flag = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (exec, flag) = (exec.clone(), flag.clone());
            std::thread::spawn(move || {
                attach(exec);
                park_until(&|| flag.load(Ordering::SeqCst));
                detach();
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        flag.store(true, Ordering::SeqCst);
        // This thread has the executor too, so its wake reaches the waiter.
        attach(exec);
        wake();
        detach();
        waiter.join().unwrap();
    }

    #[test]
    fn detach_leaves_a_thread_with_no_executor() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        attach(exec);
        assert!(current().is_some());
        detach();
        assert!(current().is_none());
        // A wake with no executor is a no-op, not an error.
        wake();
    }
}
