// src/interpreter/condvar.rs
//! The state behind `Condvar` (docs/ASYNC_SYNC_DESIGN.md, AS5d).
//!
//! A condition variable lets a task that holds a `Mutex` guard wait until another task says the data
//! under the mutex has changed. `cv.wait(g)` lets the mutex go, waits, takes the mutex again and
//! refreshes the guard (`interpreter/guard.rs`); `cv.notify_one()` and `cv.notify_all()` release
//! waiters. The mutex is the guard's business. This file is only the queue of waiters.
//!
//! # Tickets
//!
//! A waiter takes a ticket from `next` while it still holds the mutex, then lets the mutex go and
//! parks until `served` is above its ticket. `notify_one` raises `served` by one, which releases the
//! oldest waiter, and `notify_all` raises `served` to `next`, which releases every waiter that has a
//! ticket. Two things follow:
//!
//! - A notification with nobody waiting is lost, as in Rust: `served` never goes above `next`, so a
//!   task that starts to wait later is not released by it.
//! - A waiter is released exactly once, in the order it came, and never by a wake that was meant for
//!   another waiter. A task that is woken has no wake-up to share, so `wait` does not return early.
//!   A program should still check its condition in a loop, since another task may have taken what
//!   the notification was about before this one took the mutex again.
//!
//! Taking the ticket while the mutex is held is what makes a notification that is sent right after
//! the mutex is let go reach the waiter: the ticket is already there, and the wait is over the moment
//! it is looked at.

use std::sync::atomic::{AtomicU64, Ordering};

use super::park;

pub struct CondvarCell {
    /// Tickets handed out so far.
    next: AtomicU64,
    /// Tickets below this are released.
    served: AtomicU64,
}

impl CondvarCell {
    pub fn new() -> CondvarCell {
        CondvarCell { next: AtomicU64::new(0), served: AtomicU64::new(0) }
    }

    /// Join the queue of waiters. Call it while the mutex is still held.
    pub fn register(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst)
    }

    /// Has `ticket` been released?
    pub fn is_released(&self, ticket: u64) -> bool {
        self.served.load(Ordering::SeqCst) > ticket
    }

    /// Wait through the executor until `ticket` is released.
    pub fn park(&self, ticket: u64) {
        park::park_until(&|| self.is_released(ticket));
    }

    /// Release the oldest waiter. Nothing happens when nobody waits.
    pub fn notify_one(&self) {
        loop {
            let served = self.served.load(Ordering::SeqCst);
            if served >= self.next.load(Ordering::SeqCst) {
                return;
            }
            if self.served.compare_exchange(served, served + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                park::wake();
                return;
            }
        }
    }

    /// Release every task that is waiting now. Tasks that start to wait later are not released.
    pub fn notify_all(&self) {
        let target = self.next.load(Ordering::SeqCst);
        let before = self.served.fetch_max(target, Ordering::SeqCst);
        if before < target {
            park::wake();
        }
    }

    /// How many tasks wait now.
    pub fn waiting(&self) -> usize {
        // `served` is read first: it never goes above `next`, so the difference is never negative.
        let served = self.served.load(Ordering::SeqCst);
        let next = self.next.load(Ordering::SeqCst);
        (next - served) as usize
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
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_new_condvar_has_nobody_waiting() {
        assert_eq!(CondvarCell::new().waiting(), 0);
    }

    #[test]
    fn tickets_are_handed_out_in_order() {
        let cv = CondvarCell::new();
        assert_eq!((cv.register(), cv.register(), cv.register()), (0, 1, 2));
        assert_eq!(cv.waiting(), 3);
    }

    #[test]
    fn notify_one_releases_the_oldest_waiter_only() {
        let cv = CondvarCell::new();
        let (a, b, c) = (cv.register(), cv.register(), cv.register());
        cv.notify_one();
        assert!(cv.is_released(a));
        assert!(!cv.is_released(b) && !cv.is_released(c));
        assert_eq!(cv.waiting(), 2);
        cv.notify_one();
        assert!(cv.is_released(b) && !cv.is_released(c));
    }

    #[test]
    fn notify_all_releases_every_waiter() {
        let cv = CondvarCell::new();
        let tickets: Vec<u64> = (0..4).map(|_| cv.register()).collect();
        cv.notify_all();
        assert!(tickets.iter().all(|t| cv.is_released(*t)));
        assert_eq!(cv.waiting(), 0);
    }

    #[test]
    fn a_notification_with_nobody_waiting_is_lost() {
        let cv = CondvarCell::new();
        cv.notify_one();
        cv.notify_all();
        cv.notify_one();
        let ticket = cv.register();
        assert!(!cv.is_released(ticket), "a task that starts to wait later is not released by an old notification");
        assert_eq!(cv.waiting(), 1);
    }

    #[test]
    fn notify_all_does_not_release_a_task_that_waits_afterwards() {
        let cv = CondvarCell::new();
        let early = cv.register();
        cv.notify_all();
        let late = cv.register();
        assert!(cv.is_released(early));
        assert!(!cv.is_released(late));
    }

    #[test]
    fn more_notify_one_calls_than_waiters_leave_nothing_behind() {
        let cv = CondvarCell::new();
        let first = cv.register();
        cv.notify_one();
        cv.notify_one();
        cv.notify_one();
        assert!(cv.is_released(first));
        let second = cv.register();
        assert!(!cv.is_released(second), "the extra calls did not store wake-ups");
    }

    #[test]
    fn a_parked_waiter_is_released_by_a_notification_and_not_before() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let cv = Arc::new(CondvarCell::new());
        let ticket = cv.register();
        let waiter = {
            let (exec, cv) = (exec.clone(), cv.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                cv.park(ticket);
                park::detach();
            })
        };
        std::thread::sleep(Duration::from_millis(60));
        assert!(!waiter.is_finished(), "nothing has been notified yet");
        park::attach(exec);
        cv.notify_one();
        park::detach();
        waiter.join().unwrap();
    }

    #[test]
    fn many_threads_are_all_released_by_one_notify_all() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let cv = Arc::new(CondvarCell::new());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let ticket = cv.register();
            let (exec, cv) = (exec.clone(), cv.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                cv.park(ticket);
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
}
