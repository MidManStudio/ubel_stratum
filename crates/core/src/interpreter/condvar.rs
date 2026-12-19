// src/interpreter/condvar.rs
//! The state behind `Condvar` (docs/ASYNC_SYNC_DESIGN.md, AS5d and AS5e).
//!
//! A condition variable lets a task that holds a `Mutex` guard wait until another task says the data
//! under the mutex has changed. `cv.wait(g)` lets the mutex go, waits, takes the mutex again and
//! refreshes the guard (`interpreter/guard.rs`); `cv.notify_one()` and `cv.notify_all()` release
//! waiters; `cv.wait_timeout(g, d)` is `wait` that gives up after `d`. The mutex is the guard's
//! business. This file is only the queue of waiters.
//!
//! # The queue
//!
//! A waiter joins the queue while it still holds the mutex, then lets the mutex go and parks until
//! its own flag is set. `notify_one` takes the oldest waiter off the queue and sets its flag, and
//! `notify_all` does that for every waiter in the queue. Three things follow:
//!
//! - A notification with nobody waiting is lost, as in Rust: nothing is queued for a later waiter.
//! - A waiter is released exactly once, in the order it came, and never by a notification meant for
//!   another waiter, so `wait` does not return early. A program should still check its condition in a
//!   loop, since another task may have taken what the notification was about before this one took
//!   the mutex again.
//! - A waiter that gives up (a timed wait whose time ran out) takes itself off the queue, so a later
//!   `notify_one` goes to a task that is still waiting and not to one that has left. If the
//!   notification came at the same moment, the waiter was already off the queue and counts as notified.
//!
//! Joining the queue while the mutex is held is what makes a notification that is sent the moment
//! the mutex is let go reach the waiter: it is already queued, so its flag is set before it parks and
//! the wait is over the moment it is looked at.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::cancel::Cancelled;
use super::park;

/// One task that waits. Its flag is the only thing the park condition reads.
pub struct Waiter {
    released: AtomicBool,
}

impl Waiter {
    /// Has a notification released this waiter?
    pub fn is_released(&self) -> bool {
        self.released.load(Ordering::SeqCst)
    }
}

pub struct CondvarCell {
    queue: Mutex<VecDeque<Arc<Waiter>>>,
    /// The length of the queue, to print it and to decide whether a notification has anything to do.
    len: AtomicUsize,
}

impl CondvarCell {
    pub fn new() -> CondvarCell {
        CondvarCell { queue: Mutex::new(VecDeque::new()), len: AtomicUsize::new(0) }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, VecDeque<Arc<Waiter>>> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Join the queue of waiters. Call it while the mutex is still held.
    pub fn register(&self) -> Arc<Waiter> {
        let waiter = Arc::new(Waiter { released: AtomicBool::new(false) });
        let mut queue = self.queue();
        queue.push_back(waiter.clone());
        self.len.store(queue.len(), Ordering::SeqCst);
        waiter
    }

    /// Wait through the executor until a notification releases `waiter`.
    pub fn park(&self, waiter: &Arc<Waiter>) -> Result<(), Cancelled> {
        if park::park_until(&|| waiter.is_released()).is_err() {
            // A waiter leaves the queue when it is cancelled. A notification that came in the
            // meantime is not lost: the wait was over, and the cancellation shows at the next check.
            return if self.cancel(waiter) { Ok(()) } else { Err(Cancelled) };
        }
        Ok(())
    }

    /// Wait through the executor until a notification releases `waiter` or `deadline` passes. `true`
    /// when it was notified, `false` when the time ran out first; a timed-out waiter has left the queue.
    pub fn park_until_deadline(
        &self,
        waiter:   &Arc<Waiter>,
        deadline: std::time::Instant,
    ) -> Result<bool, Cancelled> {
        match park::park_until_deadline(&|| waiter.is_released(), deadline) {
            Ok(true)  => Ok(true),
            Ok(false) => Ok(self.cancel(waiter)),
            Err(_)    => if self.cancel(waiter) { Ok(true) } else { Err(Cancelled) },
        }
    }

    /// Leave the queue without having been notified. `false` when the waiter was still queued and is
    /// now gone (it timed out); `true` when a notification had already taken it off (it was notified).
    fn cancel(&self, waiter: &Arc<Waiter>) -> bool {
        let mut queue = self.queue();
        match queue.iter().position(|w| Arc::ptr_eq(w, waiter)) {
            Some(at) => {
                queue.remove(at);
                self.len.store(queue.len(), Ordering::SeqCst);
                false
            }
            None => true,
        }
    }

    /// Release the oldest waiter. Nothing happens when nobody waits.
    pub fn notify_one(&self) {
        let released = {
            let mut queue = self.queue();
            let waiter = queue.pop_front();
            self.len.store(queue.len(), Ordering::SeqCst);
            waiter
        };
        if let Some(waiter) = released {
            waiter.released.store(true, Ordering::SeqCst);
            park::wake();
        }
    }

    /// Release every task that is waiting now. Tasks that start to wait later are not released.
    pub fn notify_all(&self) {
        let released: Vec<Arc<Waiter>> = {
            let mut queue = self.queue();
            let all = queue.drain(..).collect();
            self.len.store(0, Ordering::SeqCst);
            all
        };
        if !released.is_empty() {
            for waiter in &released {
                waiter.released.store(true, Ordering::SeqCst);
            }
            park::wake();
        }
    }

    /// How many tasks wait now.
    pub fn waiting(&self) -> usize {
        self.len.load(Ordering::SeqCst)
    }
}

impl Default for CondvarCell {
    fn default() -> Self {
        CondvarCell::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::executor::{DefaultExecutor, Executor};
    use std::time::{Duration, Instant};

    #[test]
    fn a_new_condvar_has_nobody_waiting() {
        assert_eq!(CondvarCell::new().waiting(), 0);
    }

    #[test]
    fn joining_the_queue_counts_a_waiter_and_nobody_is_released_yet() {
        let cv = CondvarCell::new();
        let (a, b, c) = (cv.register(), cv.register(), cv.register());
        assert_eq!(cv.waiting(), 3);
        assert!(!a.is_released() && !b.is_released() && !c.is_released());
    }

    #[test]
    fn notify_one_releases_the_oldest_waiter_only() {
        let cv = CondvarCell::new();
        let (a, b, c) = (cv.register(), cv.register(), cv.register());
        cv.notify_one();
        assert!(a.is_released());
        assert!(!b.is_released() && !c.is_released());
        assert_eq!(cv.waiting(), 2);
        cv.notify_one();
        assert!(b.is_released() && !c.is_released());
    }

    #[test]
    fn notify_all_releases_every_waiter() {
        let cv = CondvarCell::new();
        let waiters: Vec<Arc<Waiter>> = (0..4).map(|_| cv.register()).collect();
        cv.notify_all();
        assert!(waiters.iter().all(|w| w.is_released()));
        assert_eq!(cv.waiting(), 0);
    }

    #[test]
    fn a_notification_with_nobody_waiting_is_lost() {
        let cv = CondvarCell::new();
        cv.notify_one();
        cv.notify_all();
        cv.notify_one();
        let waiter = cv.register();
        assert!(!waiter.is_released(), "a task that starts to wait later is not released by an old notification");
        assert_eq!(cv.waiting(), 1);
    }

    #[test]
    fn notify_all_does_not_release_a_task_that_waits_afterwards() {
        let cv = CondvarCell::new();
        let early = cv.register();
        cv.notify_all();
        let late = cv.register();
        assert!(early.is_released());
        assert!(!late.is_released());
    }

    #[test]
    fn more_notify_one_calls_than_waiters_leave_nothing_behind() {
        let cv = CondvarCell::new();
        let first = cv.register();
        cv.notify_one();
        cv.notify_one();
        cv.notify_one();
        assert!(first.is_released());
        let second = cv.register();
        assert!(!second.is_released(), "the extra calls did not store wake-ups");
    }

    #[test]
    fn a_timed_wait_that_runs_out_leaves_the_queue_and_says_it_timed_out() {
        let cv = CondvarCell::new();
        let waiter = cv.register();
        let started = Instant::now();
        assert!(!cv.park_until_deadline(&waiter, started + Duration::from_millis(40)).unwrap());
        assert!(started.elapsed() >= Duration::from_millis(40));
        assert_eq!(cv.waiting(), 0, "the waiter that gave up is no longer counted");
        assert!(!waiter.is_released());
    }

    #[test]
    fn a_waiter_that_timed_out_does_not_swallow_the_next_notify_one() {
        let cv = CondvarCell::new();
        let gone = cv.register();
        assert!(!cv.park_until_deadline(&gone, Instant::now() - Duration::from_millis(1)).unwrap());
        let stays = cv.register();
        cv.notify_one();
        assert!(stays.is_released(), "the notification went to the task that is still waiting");
        assert!(!gone.is_released());
    }

    #[test]
    fn a_waiter_released_just_as_its_time_ran_out_counts_as_notified() {
        let cv = CondvarCell::new();
        let waiter = cv.register();
        cv.notify_one();
        // The deadline is past, but the notification came first: it was notified.
        assert!(cv.park_until_deadline(&waiter, Instant::now() - Duration::from_millis(1)).unwrap());
    }

    #[test]
    fn giving_up_tells_a_waiter_that_is_still_queued_from_one_that_was_notified() {
        let cv = CondvarCell::new();
        let gone = cv.register();
        let notified = cv.register();
        let other = cv.register();
        cv.notify_one();
        assert!(gone.is_released(), "the oldest was released");
        assert!(cv.cancel(&gone), "already off the queue: it counts as notified");
        assert_eq!(cv.waiting(), 2);
        assert!(!cv.cancel(&notified), "still queued: it timed out, and is off the queue now");
        assert_eq!(cv.waiting(), 1);
        assert!(!notified.is_released());
        assert!(!cv.cancel(&other) && cv.waiting() == 0);
    }

    #[test]
    fn a_parked_waiter_is_released_by_a_notification_and_not_before() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let cv = Arc::new(CondvarCell::new());
        let waiter = cv.register();
        let thread = {
            let (exec, cv, waiter) = (exec.clone(), cv.clone(), waiter.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                cv.park(&waiter).unwrap();
                park::detach();
            })
        };
        std::thread::sleep(Duration::from_millis(60));
        assert!(!thread.is_finished(), "nothing has been notified yet");
        park::attach(exec);
        cv.notify_one();
        park::detach();
        thread.join().unwrap();
    }

    #[test]
    fn a_timed_waiter_is_released_by_a_notification_before_the_deadline() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let cv = Arc::new(CondvarCell::new());
        let waiter = cv.register();
        let began = Instant::now();
        let thread = {
            let (exec, cv, waiter) = (exec.clone(), cv.clone(), waiter.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let notified = cv.park_until_deadline(&waiter, Instant::now() + Duration::from_secs(30)).unwrap();
                park::detach();
                notified
            })
        };
        std::thread::sleep(Duration::from_millis(60));
        park::attach(exec);
        cv.notify_all();
        park::detach();
        assert!(thread.join().unwrap());
        assert!(began.elapsed() < Duration::from_secs(10), "it ended at the notification, not at its 30 second deadline");
    }

    #[test]
    fn many_threads_are_all_released_by_one_notify_all() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let cv = Arc::new(CondvarCell::new());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let waiter = cv.register();
            let (exec, cv) = (exec.clone(), cv.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                cv.park(&waiter).unwrap();
                park::detach();
            }));
        }
        std::thread::sleep(Duration::from_millis(60));
        park::attach(exec);
        cv.notify_all();
        park::detach();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(cv.waiting(), 0);
    }

    // ── Cancellation (AS6) ──────────────────────────────────────────────────────

    #[test]
    fn a_waiter_that_is_cancelled_leaves_the_queue() {
        use crate::interpreter::cancel::support::HookExecutor;
        use crate::interpreter::cancel::{self, CancelToken, Cancelled};
        let cv = CondvarCell::new();
        let waiter = cv.register();
        assert_eq!(cv.waiting(), 1);
        park::attach(HookExecutor::new());
        let token = CancelToken::new(None);
        token.cancel();
        let _entered = cancel::enter(Some(token));
        assert_eq!(cv.park(&waiter), Err(Cancelled));
        assert_eq!(cv.waiting(), 0, "a cancelled waiter is not left in the queue to be notified");
        park::detach();
    }

    #[test]
    fn a_waiter_cancelled_and_notified_at_the_same_moment_counts_as_notified() {
        use crate::interpreter::cancel::support::HookExecutor;
        use crate::interpreter::cancel::{self, CancelToken};
        let cv = Arc::new(CondvarCell::new());
        let waiter = cv.register();
        let exec = HookExecutor::new();
        let token = CancelToken::new(None);
        let (cv2, t2) = (Arc::clone(&cv), token.clone());
        // The task is cancelled, the wait sees it, and only then does the notification land.
        exec.set_before(move || t2.cancel());
        exec.set_after(move || cv2.notify_one());
        park::attach(exec);
        let _entered = cancel::enter(Some(token));
        assert_eq!(cv.park(&waiter), Ok(()), "the notification is not lost");
        park::detach();
    }

    #[test]
    fn a_timed_waiter_cancelled_and_notified_at_the_same_moment_counts_as_notified() {
        use crate::interpreter::cancel::support::HookExecutor;
        use crate::interpreter::cancel::{self, CancelToken};
        let cv = Arc::new(CondvarCell::new());
        let waiter = cv.register();
        let exec = HookExecutor::new();
        let token = CancelToken::new(None);
        let (cv2, t2) = (Arc::clone(&cv), token.clone());
        exec.set_before(move || t2.cancel());
        exec.set_after(move || cv2.notify_one());
        park::attach(exec);
        let _entered = cancel::enter(Some(token));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        assert_eq!(cv.park_until_deadline(&waiter, deadline), Ok(true));
        park::detach();
    }
}
