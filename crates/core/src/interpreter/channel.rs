// src/interpreter/channel.rs
//! The queue behind `Channel<T>` (docs/ASYNC_SYNC_DESIGN.md, AS5c).
//!
//! A channel is a first-in first-out queue that tasks put values into with `send` and take values
//! out of with `recv`. Any number of tasks may do either (multi-producer, multi-consumer), and the
//! handle is shared: a clone, or a send to a task, reaches the same queue.
//!
//! The values are kept as plain data (`Sent`, as in a `Mutex`), so what goes in has to be `Send`
//! and each receiver gets a private copy built on its own thread. The queue sits behind an
//! ordinary mutex that is held only for the moment of pushing or popping. The conditions a waiter
//! parks on may only read atomics (`park.rs`), so the length of the queue and whether the channel
//! is closed are kept in atomics as well, written under the same mutex as the queue.
//!
//! - A channel made with `Channel.new()` is unbounded: `send` never waits.
//! - A channel made with `Channel.bounded(n)` holds at most `n` values: `send` on a full channel
//!   waits through the executor until a receiver makes room, or the channel is closed.
//! - `recv` on an empty channel waits until a value arrives, or the channel is closed.
//! - `close()` ends the channel. What is already queued can still be received; after that `recv`
//!   gives nothing. A `send` on a closed channel puts nothing in and says so.
//!
//! A wait raises the count of waiters first, and a change wakes only when that count is not 0, so a
//! wake is never missed and a channel nobody waits for costs a load.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::cancel::Cancelled;
use super::park;
use super::send::{self, Sent};
use super::value::Value;

/// The capacity of a channel that has none.
const UNBOUNDED: usize = usize::MAX;

pub struct ChannelCell {
    queue: Mutex<VecDeque<Sent>>,
    /// The length of `queue`, for the conditions that waiters park on.
    len: AtomicUsize,
    /// How many values the channel holds at most, or `UNBOUNDED`.
    capacity: usize,
    closed: AtomicBool,
    /// Threads that wait on the channel: a change wakes only when this is not 0.
    waiters: AtomicUsize,
}

impl ChannelCell {
    /// A channel that holds any number of values.
    pub fn unbounded() -> ChannelCell {
        ChannelCell::with_capacity(UNBOUNDED)
    }

    /// A channel that holds at most `capacity` values. A capacity of 0 would need a sender and a
    /// receiver to meet, which a queue cannot give, so it is refused.
    pub fn bounded(capacity: i64) -> Result<ChannelCell, String> {
        if capacity < 1 {
            return Err(format!("`Channel.bounded` takes a capacity of at least 1, got {capacity}"));
        }
        Ok(ChannelCell::with_capacity(capacity as usize))
    }

    fn with_capacity(capacity: usize) -> ChannelCell {
        ChannelCell {
            queue: Mutex::new(VecDeque::new()),
            len: AtomicUsize::new(0),
            capacity,
            closed: AtomicBool::new(false),
            waiters: AtomicUsize::new(0),
        }
    }

    /// The capacity, or `None` for an unbounded channel.
    pub fn capacity(&self) -> Option<usize> {
        if self.capacity == UNBOUNDED { None } else { Some(self.capacity) }
    }

    /// The number of values queued now.
    pub fn len(&self) -> usize {
        self.len.load(Ordering::SeqCst)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// End the channel and wake everyone who waits on it. Closing twice is fine.
    pub fn close(&self) {
        // Set under the lock that `send` checks under, so nothing is queued once this has returned.
        {
            let _queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.closed.store(true, Ordering::SeqCst);
        }
        self.wake_waiters();
    }

    /// Put `value` in. `Ok(true)` when it was queued, `Ok(false)` when the channel is closed (the
    /// value is dropped), an error when the value cannot be copied (a closure, a `Shared`, a task).
    /// On a full channel this waits through the executor.
    pub fn send(&self, value: &Value, declared_functions: usize) -> Result<bool, String> {
        let sent = send::encode(std::slice::from_ref(value), declared_functions)
            .map_err(|e| e.replace("cannot be sent to another task", "cannot be sent through a `Channel`"))?;
        loop {
            if self.is_closed() {
                return Ok(false);
            }
            {
                let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                // Closed is read again under the lock, so a close that raced with the check above
                // is honoured: nothing is queued once `close` has returned.
                if self.is_closed() {
                    return Ok(false);
                }
                if queue.len() < self.capacity {
                    queue.push_back(sent);
                    self.len.store(queue.len(), Ordering::SeqCst);
                    drop(queue);
                    self.wake_waiters();
                    return Ok(true);
                }
            }
            self.waiters.fetch_add(1, Ordering::SeqCst);
            let parked = park::park_until(&|| self.is_closed() || self.len.load(Ordering::SeqCst) < self.capacity);
            self.waiters.fetch_sub(1, Ordering::SeqCst);
            parked?;
        }
    }

    /// Take the oldest value out, waiting through the executor while the channel is empty.
    /// `None` when the channel is closed and nothing is left.
    pub fn recv(&self) -> Result<Option<Value>, Cancelled> {
        loop {
            if let Some(v) = self.try_recv() {
                return Ok(Some(v));
            }
            if self.is_closed() && self.is_empty() {
                return Ok(None);
            }
            self.waiters.fetch_add(1, Ordering::SeqCst);
            let parked = park::park_until(&|| self.is_closed() || self.len.load(Ordering::SeqCst) > 0);
            self.waiters.fetch_sub(1, Ordering::SeqCst);
            parked?;
        }
    }

    /// Take the oldest value out, waiting through the executor until `deadline` while the channel is
    /// empty. `None` when the time ran out, or when the channel is closed and nothing is left (`is_closed`
    /// says which). A value that is there is taken even with a deadline already past.
    pub fn recv_until(&self, deadline: std::time::Instant) -> Result<Option<Value>, Cancelled> {
        loop {
            if let Some(v) = self.try_recv() {
                return Ok(Some(v));
            }
            if self.is_closed() && self.is_empty() {
                return Ok(None);
            }
            if std::time::Instant::now() >= deadline {
                return Ok(None);
            }
            self.waiters.fetch_add(1, Ordering::SeqCst);
            let parked = park::park_until_deadline(
                &|| self.is_closed() || self.len.load(Ordering::SeqCst) > 0,
                deadline,
            );
            self.waiters.fetch_sub(1, Ordering::SeqCst);
            if !parked? {
                // A value that came at the deadline is still taken.
                return Ok(self.try_recv());
            }
        }
    }

    /// Take the oldest value out if there is one, and never wait.
    pub fn try_recv(&self) -> Option<Value> {
        let sent = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let sent = queue.pop_front()?;
            self.len.store(queue.len(), Ordering::SeqCst);
            sent
        };
        self.wake_waiters();
        Some(sent.decode().into_iter().next().expect("a queued item holds one value"))
    }

    fn wake_waiters(&self) {
        if self.waiters.load(Ordering::SeqCst) > 0 {
            park::wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::executor::{DefaultExecutor, Executor};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    fn int(n: i64) -> Value { Value::Int(n) }

    fn as_int(v: Value) -> i64 {
        match v { Value::Int(n) => n, other => panic!("not an int: {}", other.type_name()) }
    }

    fn unbounded() -> Arc<ChannelCell> {
        Arc::new(ChannelCell::unbounded())
    }

    fn bounded(n: i64) -> Arc<ChannelCell> {
        Arc::new(ChannelCell::bounded(n).unwrap())
    }

        #[test]
    fn a_timed_recv_takes_a_value_that_is_there_and_gives_up_on_an_empty_channel() {
        let c = unbounded();
        c.send(&int(4), 0).unwrap();
        let past = std::time::Instant::now() - Duration::from_millis(5);
        assert_eq!(as_int(c.recv_until(past).unwrap().unwrap()), 4);
        assert!(c.recv_until(past).unwrap().is_none());
        let started = std::time::Instant::now();
        assert!(c.recv_until(started + Duration::from_millis(40)).unwrap().is_none());
        assert!(started.elapsed() >= Duration::from_millis(40));
        assert!(!c.is_closed(), "a timeout does not close the channel");
        assert_eq!(c.waiters.load(Ordering::SeqCst), 0, "the waiter is not left counted");
    }

    #[test]
    fn a_timed_recv_on_a_closed_empty_channel_returns_at_once() {
        let c = unbounded();
        c.close();
        let started = std::time::Instant::now();
        assert!(c.recv_until(started + Duration::from_secs(30)).unwrap().is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_timed_recv_gets_a_value_sent_before_the_deadline() {
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let c = unbounded();
        let began = std::time::Instant::now();
        let receiver = {
            let (exec, c) = (exec.clone(), c.clone());
            thread::spawn(move || {
                park::attach(exec);
                let got = c.recv_until(std::time::Instant::now() + Duration::from_secs(30)).unwrap().map(as_int);
                park::detach();
                got
            })
        };
        thread::sleep(Duration::from_millis(50));
        park::attach(exec);
        c.send(&int(9), 0).unwrap();
        park::detach();
        assert_eq!(receiver.join().unwrap(), Some(9));
        assert!(began.elapsed() < Duration::from_secs(10), "it ended at the send, not at its 30 second deadline");
    }

    #[test]
    fn values_come_out_in_the_order_they_went_in() {
        let c = unbounded();
        for n in 1..=3 {
            assert_eq!(c.send(&int(n), 0), Ok(true));
        }
        assert_eq!(c.len(), 3);
        let got: Vec<i64> = (0..3).map(|_| as_int(c.try_recv().unwrap())).collect();
        assert_eq!(got, vec![1, 2, 3]);
        assert!(c.is_empty());
        assert!(c.try_recv().is_none());
    }

    #[test]
    fn a_capacity_below_one_is_refused() {
        assert!(ChannelCell::bounded(0).err().expect("0 is refused").contains("at least 1"));
        assert!(ChannelCell::bounded(-4).is_err());
        assert_eq!(ChannelCell::bounded(2).unwrap().capacity(), Some(2));
        assert_eq!(ChannelCell::unbounded().capacity(), None);
    }

    #[test]
    fn a_value_that_cannot_be_copied_is_refused_and_nothing_is_queued() {
        let c = unbounded();
        let err = c.send(&Value::Function(4), 0).unwrap_err();
        assert!(!err.is_empty());
        assert!(c.is_empty());
    }

    #[test]
    fn a_closed_channel_still_gives_what_it_holds_and_then_nothing() {
        let c = unbounded();
        c.send(&int(1), 0).unwrap();
        c.send(&int(2), 0).unwrap();
        c.close();
        assert!(c.is_closed());
        assert_eq!(as_int(c.recv().unwrap().unwrap()), 1);
        assert_eq!(as_int(c.recv().unwrap().unwrap()), 2);
        assert!(c.recv().unwrap().is_none(), "closed and empty gives nothing, without waiting");
        c.close();
    }

    #[test]
    fn a_send_on_a_closed_channel_queues_nothing_and_says_so() {
        let c = bounded(1);
        c.close();
        assert_eq!(c.send(&int(1), 0), Ok(false));
        assert!(c.is_empty());
    }

    #[test]
    fn a_receiver_waits_for_a_value_and_is_woken_by_the_send() {
        let c = unbounded();
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let (rx, e2) = (Arc::clone(&c), exec.clone());
        let receiver = thread::spawn(move || {
            park::attach(e2);
            let v = rx.recv().unwrap().map(as_int);
            park::detach();
            v
        });
        thread::sleep(Duration::from_millis(80));
        park::attach(exec);
        c.send(&int(42), 0).unwrap();
        park::detach();
        assert_eq!(receiver.join().unwrap(), Some(42));
    }

    #[test]
    fn a_receiver_that_waits_is_released_by_close_with_nothing() {
        let c = unbounded();
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let (rx, e2) = (Arc::clone(&c), exec.clone());
        let receiver = thread::spawn(move || {
            park::attach(e2);
            let v = rx.recv().unwrap().map(as_int);
            park::detach();
            v
        });
        thread::sleep(Duration::from_millis(80));
        park::attach(exec);
        c.close();
        park::detach();
        assert_eq!(receiver.join().unwrap(), None);
    }

    #[test]
    fn a_sender_waits_on_a_full_channel_until_a_receiver_makes_room() {
        let c = bounded(1);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        c.send(&int(1), 0).unwrap();
        let (tx, e2) = (Arc::clone(&c), exec.clone());
        let sender = thread::spawn(move || {
            park::attach(e2);
            let r = tx.send(&int(2), 0);
            park::detach();
            r
        });
        thread::sleep(Duration::from_millis(80));
        assert_eq!(c.len(), 1, "the second send is still waiting for room");
        assert_eq!(as_int(c.recv().unwrap().unwrap()), 1);
        assert_eq!(sender.join().unwrap(), Ok(true));
        assert_eq!(as_int(c.recv().unwrap().unwrap()), 2);
        park::detach();
    }

    #[test]
    fn a_sender_that_waits_is_released_by_close_and_told_it_was_not_queued() {
        let c = bounded(1);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        park::attach(exec.clone());
        c.send(&int(1), 0).unwrap();
        let (tx, e2) = (Arc::clone(&c), exec.clone());
        let sender = thread::spawn(move || {
            park::attach(e2);
            let r = tx.send(&int(2), 0);
            park::detach();
            r
        });
        thread::sleep(Duration::from_millis(80));
        c.close();
        assert_eq!(sender.join().unwrap(), Ok(false));
        assert_eq!(c.len(), 1, "what was queued before the close stays");
        park::detach();
    }

    #[test]
    fn nothing_is_queued_once_close_has_returned() {
        // Senders race a close. Whatever got in did so before `close` returned: the length read
        // right after it is the length for good.
        for _ in 0..40 {
            let c = unbounded();
            let senders: Vec<_> = (0..4)
                .map(|_| {
                    let tx = Arc::clone(&c);
                    thread::spawn(move || {
                        let mut sent = 0;
                        while tx.send(&int(1), 0) == Ok(true) && sent < 200_000 {
                            sent += 1;
                        }
                    })
                })
                .collect();
            thread::sleep(Duration::from_millis(2));
            c.close();
            let at_close = c.len();
            for s in senders {
                s.join().unwrap();
            }
            assert_eq!(c.len(), at_close, "a send got in after the close had returned");
        }
    }

    #[test]
    fn many_senders_and_receivers_lose_and_repeat_nothing() {
        let c = bounded(3);
        let exec: Arc<dyn Executor> = Arc::new(DefaultExecutor::new());
        let mut senders = Vec::new();
        for s in 0..4i64 {
            let (tx, e) = (Arc::clone(&c), exec.clone());
            senders.push(thread::spawn(move || {
                park::attach(e);
                for n in 0..50 {
                    assert_eq!(tx.send(&int(s * 1000 + n), 0), Ok(true));
                }
                park::detach();
            }));
        }
        let mut receivers = Vec::new();
        for _ in 0..3 {
            let (rx, e) = (Arc::clone(&c), exec.clone());
            receivers.push(thread::spawn(move || {
                park::attach(e);
                let mut got = Vec::new();
                while let Some(v) = rx.recv().unwrap() {
                    got.push(as_int(v));
                }
                park::detach();
                got
            }));
        }
        for s in senders {
            s.join().unwrap();
        }
        park::attach(exec);
        c.close();
        park::detach();
        let mut all: Vec<i64> = receivers.into_iter().flat_map(|r| r.join().unwrap()).collect();
        all.sort();
        let mut want: Vec<i64> = (0..4i64).flat_map(|s| (0..50).map(move |n| s * 1000 + n)).collect();
        want.sort();
        assert_eq!(all, want, "every value arrives once");
    }
}
