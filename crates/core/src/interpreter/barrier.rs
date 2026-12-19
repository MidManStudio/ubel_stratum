// src/interpreter/barrier.rs
//! The rendezvous behind `Barrier` (docs/ASYNC_SYNC_DESIGN.md, AS5d).
//!
//! A barrier made for `n` tasks holds each task that calls `wait` until `n` of them have called it,
//! and then lets all of them go. It is reusable: once a round is over the next `n` calls make the
//! next round, which is what a frame lock-step needs (every task finishes its part of the frame,
//! waits, and starts the next part together with the others).
//!
//! `wait` gives `true` to the one task that arrived last in the round and `false` to the others, as
//! the leader flag of Rust's `Barrier`. The last task does not wait: it ends the round.
//!
//! The count of arrivals sits behind a small mutex, held only to bump it, so that a task that
//! returns from one round and calls `wait` again cannot be counted into the round that is closing.
//! The round number is an atomic, because the condition that a waiter parks on may only read atomics
//! (`park.rs`): a waiter keeps the number of its round and is released when it changes.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::cancel::Cancelled;
use super::park;

pub struct BarrierCell {
    parties: usize,
    /// Tasks that have called `wait` in the round that is open.
    arrived: Mutex<usize>,
    /// The same count, for printing a barrier without taking its mutex.
    waiting: AtomicUsize,
    /// The number of the open round: it goes up when a round ends.
    round: AtomicU64,
}

impl BarrierCell {
    /// A barrier for `parties` tasks. A count below 1 is refused: a barrier nobody can reach would
    /// never open.
    pub fn new(parties: i64) -> Result<BarrierCell, String> {
        if parties < 1 {
            return Err(format!("`Barrier.new` takes a count of at least 1, got {parties}"));
        }
        Ok(BarrierCell {
            parties: parties as usize,
            arrived: Mutex::new(0),
            waiting: AtomicUsize::new(0),
            round: AtomicU64::new(0),
        })
    }

    pub fn parties(&self) -> usize {
        self.parties
    }

    /// How many tasks wait in the open round now.
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }

    /// Wait through the executor until `parties` tasks have called `wait`. `true` for the task that
    /// came last, `false` for the others.
    pub fn wait(&self) -> Result<bool, Cancelled> {
        let round = {
            let mut arrived = self.arrived.lock().unwrap_or_else(|e| e.into_inner());
            let round = self.round.load(Ordering::SeqCst);
            *arrived += 1;
            if *arrived == self.parties {
                // The last one in: start the next round before anyone is let go, so that a task
                // that comes back at once is counted into the new round.
                *arrived = 0;
                self.waiting.store(0, Ordering::SeqCst);
                self.round.fetch_add(1, Ordering::SeqCst);
                drop(arrived);
                if self.parties > 1 {
                    park::wake();
                }
                return Ok(true);
            }
            self.waiting.store(*arrived, Ordering::SeqCst);
            round
        };
        if park::park_until(&|| self.round.load(Ordering::SeqCst) != round).is_err() {
            // A cancelled task leaves the round it joined, so the tasks that stay are not counted
            // as waiting for it. When the round has moved on the task was already let go.
            let mut arrived = self.arrived.lock().unwrap_or_else(|e| e.into_inner());
            if self.round.load(Ordering::SeqCst) == round {
                *arrived = arrived.saturating_sub(1);
                self.waiting.store(*arrived, Ordering::SeqCst);
                return Err(Cancelled);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::executor::{DefaultExecutor, Executor};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_count_below_one_is_refused() {
        for n in [0, -1, -50] {
            let err = BarrierCell::new(n).err().expect("refused");
            assert!(err.contains("at least 1"), "{err}");
            assert!(err.contains(&n.to_string()), "{err}");
        }
        assert_eq!(BarrierCell::new(1).unwrap().parties(), 1);
    }

    #[test]
    fn a_barrier_for_one_task_never_waits_and_always_leads() {
        let b = BarrierCell::new(1).unwrap();
        assert!(b.wait().unwrap());
        assert!(b.wait().unwrap());
        assert_eq!(b.waiting(), 0);
    }

    #[test]
    fn all_tasks_leave_together_and_exactly_one_leads() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let b = Arc::new(BarrierCell::new(4).unwrap());
        let before = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let (exec, b, before) = (exec.clone(), b.clone(), before.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                before.fetch_add(1, Ordering::SeqCst);
                let led = b.wait().unwrap();
                // Everyone had arrived by the time anyone is let go.
                let seen = before.load(Ordering::SeqCst);
                park::detach();
                (led, seen)
            }));
        }
        let results: Vec<(bool, usize)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|(led, _)| *led).count(), 1, "one leader");
        assert!(results.iter().all(|(_, seen)| *seen == 4), "nobody left before the last arrived");
        assert_eq!(b.waiting(), 0);
    }

    #[test]
    fn a_task_waits_until_the_last_one_comes() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let b = Arc::new(BarrierCell::new(2).unwrap());
        let first = {
            let (exec, b) = (exec.clone(), b.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                let led = b.wait().unwrap();
                park::detach();
                led
            })
        };
        std::thread::sleep(Duration::from_millis(60));
        assert!(!first.is_finished(), "the second task has not come");
        assert_eq!(b.waiting(), 1);
        park::attach(exec);
        let led = b.wait().unwrap();
        park::detach();
        assert!(led, "the task that came last leads");
        assert!(!first.join().unwrap());
    }

    #[test]
    fn a_barrier_is_reusable_round_after_round() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let b = Arc::new(BarrierCell::new(3).unwrap());
        let leaders = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..3 {
            let (exec, b, leaders) = (exec.clone(), b.clone(), leaders.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                for _ in 0..25 {
                    if b.wait().unwrap() {
                        leaders.fetch_add(1, Ordering::SeqCst);
                    }
                }
                park::detach();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(leaders.load(Ordering::SeqCst), 25, "one leader in each of the 25 rounds");
        assert_eq!(b.waiting(), 0);
    }

    #[test]
    fn the_phases_of_a_lock_step_do_not_overlap() {
        // Each of 3 tasks adds to its own slot in phase 1; after the barrier every task sees all 3
        // adds, in every round.
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let b = Arc::new(BarrierCell::new(3).unwrap());
        let total = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..3 {
            let (exec, b, total) = (exec.clone(), b.clone(), total.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                let mut bad = 0;
                for round in 1..=20usize {
                    total.fetch_add(1, Ordering::SeqCst);
                    b.wait().unwrap();
                    if total.load(Ordering::SeqCst) != round * 3 {
                        bad += 1;
                    }
                    b.wait().unwrap();
                }
                park::detach();
                bad
            }));
        }
        let bad: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(bad, 0, "no task saw a round that was not complete");
    }

    // ── Cancellation (AS6) ──────────────────────────────────────────────────────

    #[test]
    fn a_cancelled_waiter_leaves_the_round_it_joined() {
        use crate::interpreter::cancel::support::as_task;
        use crate::interpreter::cancel::{CancelToken, Cancelled};
        use crate::interpreter::executor::{DefaultExecutor, Executor};
        let b = Arc::new(BarrierCell::new(2).unwrap());
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        // The thread that cancels is attached too, so the wake of the cancellation reaches the waiter.
        crate::interpreter::park::attach(exec.clone());
        let token = CancelToken::new(None);
        let b1 = Arc::clone(&b);
        let first = as_task(exec.clone(), token.clone(), move || b1.wait());
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert_eq!(b.waiting(), 1);
        token.cancel();
        assert_eq!(first.join().unwrap(), Err(Cancelled));
        assert_eq!(b.waiting(), 0, "the task that was cancelled is no longer counted as waiting");
        // The round is still open: one new party does not complete it, two do.
        let b2 = Arc::clone(&b);
        let second = as_task(exec.clone(), CancelToken::new(None), move || b2.wait());
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(!second.is_finished(), "one party does not complete a round of two");
        let b3 = Arc::clone(&b);
        let third = as_task(exec.clone(), CancelToken::new(None), move || b3.wait());
        let leaders = [second.join().unwrap().unwrap(), third.join().unwrap().unwrap()];
        assert_eq!(leaders.iter().filter(|l| **l).count(), 1, "one party of the round is its leader");
        crate::interpreter::park::detach();
    }
}
