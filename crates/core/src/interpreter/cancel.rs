//! Cancellation (docs/ASYNC_SYNC_DESIGN.md, AS6).
//!
//! A task is cancelled by raising a flag it can see. The flag is cooperative: the task notices it
//! at its next `await`, at its next `Task.cancelled()` check, and in every wait that parks through
//! the executor (a lock, a channel, a `Condvar`, a `Semaphore`, a `Barrier`, a `join`). A wait that
//! sees the flag stops waiting and the task unwinds with `Signal::Cancelled`, running its `using`
//! cleanups on the way, as a panic would.
//!
//! A token has a parent. A task spawned in a scope has the scope's token as its parent, and the
//! scope's token has the token of the task that opened the scope as its parent, so cancelling a task
//! cancels the scopes it opened and the tasks in them, down the whole tree, with no walk. A task
//! spawned with `Task.spawn` has no parent: it is detached and nothing but its own handle cancels it.
//!
//! The token the running thread is working for is kept in a thread local (`enter`), so the waits
//! that park can find it without being handed it.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::park;

/// Raised by a wait that ended because the task was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// What `Cancelled` becomes in the code that reports a failure as a `String`: a sentinel that
/// `signal_of` turns back into `Signal::Cancelled` where the string would have become a panic.
pub const CANCELLED_MSG: &str = "\u{1}cancelled";

impl From<Cancelled> for String {
    fn from(_: Cancelled) -> String {
        CANCELLED_MSG.to_string()
    }
}

/// The signal for an error message of a primitive: a cancellation for the sentinel, a panic for
/// everything else.
pub fn signal_of(msg: String) -> super::value::Signal {
    if msg == CANCELLED_MSG {
        super::value::Signal::Cancelled
    } else {
        super::value::Signal::Panic(msg)
    }
}

/// The flag of one task or one scope, and the flag it answers to.
#[derive(Debug)]
pub struct CancelToken {
    flag:   AtomicBool,
    parent: Option<Arc<CancelToken>>,
}

impl CancelToken {
    /// A token that is cancelled when `parent` is, or by itself.
    pub fn new(parent: Option<Arc<CancelToken>>) -> Arc<CancelToken> {
        Arc::new(CancelToken { flag: AtomicBool::new(false), parent })
    }

    /// Is this token, or one above it, cancelled? Reads atomics only, so a wait may use it in the
    /// condition it parks on.
    pub fn is_cancelled(&self) -> bool {
        if self.flag.load(Ordering::SeqCst) {
            return true;
        }
        let mut up = self.parent.as_deref();
        while let Some(t) = up {
            if t.flag.load(Ordering::SeqCst) {
                return true;
            }
            up = t.parent.as_deref();
        }
        false
    }

    /// Raise the flag and wake every waiter of this thread's executor, so a task parked in a wait
    /// looks again. Cancelling twice is the same as cancelling once.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        park::wake();
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<CancelToken>>> = const { RefCell::new(None) };
    static SUPPRESSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// While the guard lives, the waits of this thread ignore cancellation. A task that was cancelled
/// in the middle of `cv.wait(g)` still has to take its lock again before it unwinds, and the end
/// of a scope still has to wait for its children.
pub fn suppress() -> Suppressed {
    SUPPRESSED.with(|n| n.set(n.get() + 1));
    Suppressed
}

pub struct Suppressed;

impl Drop for Suppressed {
    fn drop(&mut self) {
        SUPPRESSED.with(|n| n.set(n.get().saturating_sub(1)));
    }
}

/// The token a wait on this thread watches: the current one, unless cancellation is suppressed.
pub fn current_for_wait() -> Option<Arc<CancelToken>> {
    if SUPPRESSED.with(|n| n.get()) > 0 {
        return None;
    }
    current()
}

/// The token of the task this thread is running, if it is running one. The main thread of a
/// program has none, so it is never cancelled.
pub fn current() -> Option<Arc<CancelToken>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// Has the task this thread is running been cancelled?
pub fn current_is_cancelled() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|t| t.is_cancelled()))
}

/// Make `token` the one of the running task until the guard is dropped. The guard gives back the
/// token that was current before, so a task run inline inside another one nests.
pub fn enter(token: Option<Arc<CancelToken>>) -> Entered {
    let before = CURRENT.with(|c| std::mem::replace(&mut *c.borrow_mut(), token));
    Entered { before }
}

pub struct Entered {
    before: Option<Arc<CancelToken>>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        let before = self.before.take();
        CURRENT.with(|c| *c.borrow_mut() = before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_token_is_not_cancelled_and_cancel_raises_it_once_and_for_all() {
        let t = CancelToken::new(None);
        assert!(!t.is_cancelled());
        t.cancel();
        assert!(t.is_cancelled());
        t.cancel();
        assert!(t.is_cancelled());
    }

    #[test]
    fn a_child_is_cancelled_by_its_parent_but_not_the_other_way() {
        let parent = CancelToken::new(None);
        let child  = CancelToken::new(Some(parent.clone()));
        child.cancel();
        assert!(child.is_cancelled());
        assert!(!parent.is_cancelled());
        let parent = CancelToken::new(None);
        let child  = CancelToken::new(Some(parent.clone()));
        parent.cancel();
        assert!(child.is_cancelled());
    }

    #[test]
    fn a_grandchild_follows_the_whole_chain() {
        let a = CancelToken::new(None);
        let b = CancelToken::new(Some(a.clone()));
        let c = CancelToken::new(Some(b.clone()));
        assert!(!c.is_cancelled());
        a.cancel();
        assert!(c.is_cancelled());
    }

    #[test]
    fn the_current_token_is_restored_when_the_guard_ends_and_nests() {
        assert!(current().is_none());
        assert!(!current_is_cancelled());
        let outer = CancelToken::new(None);
        let inner = CancelToken::new(None);
        {
            let _o = enter(Some(outer.clone()));
            assert!(!current_is_cancelled());
            {
                let _i = enter(Some(inner.clone()));
                inner.cancel();
                assert!(current_is_cancelled());
            }
            assert!(!current_is_cancelled());
            outer.cancel();
            assert!(current_is_cancelled());
        }
        assert!(current().is_none());
    }
}
