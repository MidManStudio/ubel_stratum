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
    /// A second token this one answers to: the task that runs this task inline (`join` of a task that
    /// no worker had started) is stuck inside it, so its cancellation has to stop this task too.
    also:   Option<Arc<CancelToken>>,
}

impl CancelToken {
    /// A token that is cancelled when `parent` is, or by itself.
    pub fn new(parent: Option<Arc<CancelToken>>) -> Arc<CancelToken> {
        Arc::new(CancelToken { flag: AtomicBool::new(false), parent, also: None })
    }

    /// A token that is cancelled by either of two tokens, or by itself. A task that runs inside
    /// another one gets it: its own token and the one of the task that runs it.
    pub fn joined(own: Arc<CancelToken>, runner: Arc<CancelToken>) -> Arc<CancelToken> {
        Arc::new(CancelToken { flag: AtomicBool::new(false), parent: Some(own), also: Some(runner) })
    }

    /// Is this token, or one above it, cancelled? Reads atomics only, so a wait may use it in the
    /// condition it parks on.
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
            || self.parent.as_deref().is_some_and(|t| t.is_cancelled())
            || self.also.as_deref().is_some_and(|t| t.is_cancelled())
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
    fn a_joined_token_is_cancelled_by_either_token_and_by_itself_only() {
        let own = CancelToken::new(None);
        let runner = CancelToken::new(None);
        let joined = CancelToken::joined(own.clone(), runner.clone());
        assert!(!joined.is_cancelled());
        runner.cancel();
        assert!(joined.is_cancelled(), "the task that runs it was cancelled");
        assert!(!own.is_cancelled(), "and its own token is not touched");
        let own = CancelToken::new(None);
        let runner = CancelToken::new(None);
        let joined = CancelToken::joined(own.clone(), runner.clone());
        own.cancel();
        assert!(joined.is_cancelled(), "its own token was cancelled");
        assert!(!runner.is_cancelled(), "and the runner is not touched");
        joined.cancel();
        assert!(joined.is_cancelled());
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

/// Executors and a task runner for the tests of the waits that cancellation reaches.
#[cfg(test)]
pub(crate) mod support {
    use super::*;
    use crate::interpreter::executor::{DefaultExecutor, Executor, Lend};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    /// The default executor, counting its wakes: a test sees that a cancelled wait woke the waiters it
    /// let through, and not only that the cancellation itself woke them.
    pub struct CountingExecutor {
        inner: DefaultExecutor,
        wakes: AtomicUsize,
    }

    impl CountingExecutor {
        pub fn new() -> Arc<CountingExecutor> {
            Arc::new(CountingExecutor { inner: DefaultExecutor::new(), wakes: AtomicUsize::new(0) })
        }

        pub fn wakes(&self) -> usize {
            self.wakes.load(Ordering::SeqCst)
        }
    }

    impl Executor for CountingExecutor {
        fn run(&self, lend: Lend<'_>) -> Result<(), String> {
            self.inner.run(lend)
        }
        fn park_until(&self, ready: &dyn Fn() -> bool) {
            self.inner.park_until(ready)
        }
        fn wake(&self) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
            self.inner.wake()
        }
        fn park_until_deadline(&self, ready: &dyn Fn() -> bool, deadline: std::time::Instant) -> bool {
            self.inner.park_until_deadline(ready, deadline)
        }
    }

    /// An executor that does not park. When asked to wait it runs the `before` hook, looks at the
    /// condition once, as a wait would, and then runs the `after` hook: a test puts the event it wants
    /// to land between what the wait sees and what it does next.
    pub struct HookExecutor {
        before: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        after:  Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }

    impl HookExecutor {
        pub fn new() -> Arc<HookExecutor> {
            Arc::new(HookExecutor { before: Mutex::new(None), after: Mutex::new(None) })
        }

        pub fn set_before(&self, f: impl Fn() + Send + Sync + 'static) {
            *self.before.lock().unwrap() = Some(Box::new(f));
        }

        pub fn set_after(&self, f: impl Fn() + Send + Sync + 'static) {
            *self.after.lock().unwrap() = Some(Box::new(f));
        }

        fn fire(hook: &Mutex<Option<Box<dyn Fn() + Send + Sync>>>) {
            if let Some(f) = hook.lock().unwrap().as_ref() {
                f();
            }
        }

        fn look(&self, ready: &dyn Fn() -> bool) {
            Self::fire(&self.before);
            ready();
            Self::fire(&self.after);
        }
    }

    impl Executor for HookExecutor {
        fn run(&self, _lend: Lend<'_>) -> Result<(), String> {
            Err("a hook executor runs nothing".to_string())
        }
        fn park_until(&self, ready: &dyn Fn() -> bool) {
            self.look(ready);
        }
        fn wake(&self) {}
        fn park_until_deadline(&self, ready: &dyn Fn() -> bool, _deadline: std::time::Instant) -> bool {
            self.look(ready);
            true
        }
    }

    /// Run `f` as a task: on a thread of its own, attached to `exec`, with `token` as the one of the task.
    pub fn as_task<T: Send + 'static>(
        exec:  Arc<dyn Executor>,
        token: Arc<CancelToken>,
        f:     impl FnOnce() -> T + Send + 'static,
    ) -> std::thread::JoinHandle<T> {
        std::thread::spawn(move || {
            park::attach(exec);
            let entered = enter(Some(token));
            let out = f();
            drop(entered);
            park::detach();
            out
        })
    }
}
