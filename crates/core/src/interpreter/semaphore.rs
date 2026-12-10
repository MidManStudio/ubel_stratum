// src/interpreter/semaphore.rs
//! The counter behind `Semaphore` (docs/ASYNC_SYNC_DESIGN.md, AS5d).
//!
//! A semaphore holds a number of permits. `acquire()` takes one, waiting through the executor while
//! there is none, and `release()` puts one back. It is the usual counting semaphore: it starts with
//! the count it was made with, `release` may take it above that count, and nothing is tied to the
//! task that acquired, so one task may release a permit that another acquired.
//!
//! The count is one atomic, because the condition that a waiter parks on may only read atomics
//! (`park.rs`). A wait raises the count of waiters first, and a release wakes only when that count
//! is not 0, so a release nobody waits for costs a compare and an add.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use super::park;

pub struct SemaphoreCell {
    permits: AtomicI64,
    /// Threads that wait for a permit: a release wakes only when this is not 0.
    waiters: AtomicUsize,
}

impl SemaphoreCell {
    /// A semaphore that starts with `permits` permits. A count below 0 is refused.
    pub fn new(permits: i64) -> Result<SemaphoreCell, String> {
        if permits < 0 {
            return Err(format!("`Semaphore.new` takes a count of at least 0, got {permits}"));
        }
        Ok(SemaphoreCell { permits: AtomicI64::new(permits), waiters: AtomicUsize::new(0) })
    }

    /// How many permits can be acquired without waiting now.
    pub fn available(&self) -> i64 {
        self.permits.load(Ordering::SeqCst)
    }

    /// Take a permit when there is one. Never waits.
    pub fn try_acquire(&self) -> bool {
        let mut current = self.permits.load(Ordering::SeqCst);
        loop {
            if current <= 0 {
                return false;
            }
            match self.permits.compare_exchange(current, current - 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(seen) => current = seen,
            }
        }
    }

    /// Take a permit, waiting through the executor while there is none.
    pub fn acquire(&self) {
        loop {
            if self.try_acquire() {
                return;
            }
            self.waiters.fetch_add(1, Ordering::SeqCst);
            park::park_until(&|| self.permits.load(Ordering::SeqCst) > 0);
            self.waiters.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Put a permit back, and wake the waiters when there are some.
    pub fn release(&self) -> Result<(), String> {
        self.permits
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |p| p.checked_add(1))
            .map_err(|_| "this `Semaphore` has more permits than it can count".to_string())?;
        if self.waiters.load(Ordering::SeqCst) > 0 {
            park::wake();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::executor::{DefaultExecutor, Executor};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_semaphore_starts_with_the_count_it_was_made_with() {
        let s = SemaphoreCell::new(3).unwrap();
        assert_eq!(s.available(), 3);
    }

    #[test]
    fn a_negative_count_is_refused_and_zero_is_fine() {
        let err = SemaphoreCell::new(-1).err().expect("refused");
        assert!(err.contains("at least 0"), "{err}");
        assert!(err.contains("-1"), "{err}");
        assert_eq!(SemaphoreCell::new(0).unwrap().available(), 0);
    }

    #[test]
    fn acquire_takes_a_permit_and_release_gives_it_back() {
        let s = SemaphoreCell::new(2).unwrap();
        s.acquire();
        assert_eq!(s.available(), 1);
        s.acquire();
        assert_eq!(s.available(), 0);
        s.release().unwrap();
        assert_eq!(s.available(), 1);
    }

    #[test]
    fn try_acquire_never_waits_and_says_whether_it_got_one() {
        let s = SemaphoreCell::new(1).unwrap();
        assert!(s.try_acquire());
        assert!(!s.try_acquire());
        assert!(!s.try_acquire());
        assert_eq!(s.available(), 0, "a failed try does not take the count below 0");
        s.release().unwrap();
        assert!(s.try_acquire());
    }

    #[test]
    fn release_may_take_the_count_above_where_it_started() {
        let s = SemaphoreCell::new(1).unwrap();
        s.release().unwrap();
        s.release().unwrap();
        assert_eq!(s.available(), 3);
    }

    #[test]
    fn a_count_that_cannot_grow_any_more_is_an_error_and_stays_put() {
        let s = SemaphoreCell::new(i64::MAX).unwrap();
        let err = s.release().unwrap_err();
        assert!(err.contains("more permits than it can count"), "{err}");
        assert_eq!(s.available(), i64::MAX);
    }

    #[test]
    fn a_waiter_gets_the_permit_that_is_released_and_not_before() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let s = Arc::new(SemaphoreCell::new(0).unwrap());
        let waiter = {
            let (exec, s) = (exec.clone(), s.clone());
            std::thread::spawn(move || {
                park::attach(exec);
                s.acquire();
                park::detach();
            })
        };
        std::thread::sleep(Duration::from_millis(60));
        assert!(!waiter.is_finished(), "there was no permit to take");
        park::attach(exec);
        s.release().unwrap();
        park::detach();
        waiter.join().unwrap();
        assert_eq!(s.available(), 0, "the waiter took the permit");
    }

    #[test]
    fn at_most_the_count_of_threads_are_inside_at_once() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let s = Arc::new(SemaphoreCell::new(2).unwrap());
        let inside = Arc::new(AtomicI64::new(0));
        let most = Arc::new(AtomicI64::new(0));
        let mut handles = Vec::new();
        for _ in 0..6 {
            let (exec, s, inside, most) = (exec.clone(), s.clone(), inside.clone(), most.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                for _ in 0..20 {
                    s.acquire();
                    let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::yield_now();
                    inside.fetch_sub(1, Ordering::SeqCst);
                    s.release().unwrap();
                }
                park::detach();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(most.load(Ordering::SeqCst) <= 2, "never more than the two permits at once");
        assert_eq!(s.available(), 2, "every permit came back");
    }

    #[test]
    fn a_release_wakes_a_parked_waiter_for_every_permit() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let s = Arc::new(SemaphoreCell::new(0).unwrap());
        let mut handles = Vec::new();
        for _ in 0..3 {
            let (exec, s) = (exec.clone(), s.clone());
            handles.push(std::thread::spawn(move || {
                park::attach(exec);
                s.acquire();
                park::detach();
            }));
        }
        std::thread::sleep(Duration::from_millis(60));
        park::attach(exec);
        for _ in 0..3 {
            s.release().unwrap();
        }
        park::detach();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(s.available(), 0);
    }
}
