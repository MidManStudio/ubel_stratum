// src/interpreter/eval/sync_prims.rs
//! The calls of the built-in synchronisation objects (docs/ASYNC_SYNC_DESIGN.md, AS5).
//!
//! `Mutex.new(v)` and `RwLock.new(v)` make a lock; `m.lock()`, `rw.read()` and `rw.write()` take it and
//! give a guard (`interpreter/guard.rs`), waiting through the executor while it is taken.
//!
//! `Channel.new()` makes a channel that holds any number of values and `Channel.bounded(n)` one that holds
//! at most `n`. Its methods are on the handle: `send(v)` gives `true` when the value was queued and
//! `false` when the channel is closed, `recv()` gives the oldest value or `null` once the channel is
//! closed and empty, `try_recv()` is `recv` that never waits, `close()` ends the channel, `len()` and
//! `is_closed()` look at it. `send` on a full channel and `recv` on an empty one wait through the
//! executor.
//!
//! `Condvar.new()` makes a condition variable. `cv.wait(g)` takes a `MutexGuard`: it puts the guard's
//! copy back, lets the mutex go, waits through the executor until `cv.notify_one()` or
//! `cv.notify_all()` releases it, takes the mutex again and refreshes the guard. `Semaphore.new(n)`
//! makes a counting semaphore with `n` permits: `acquire()` takes one and waits while there is none,
//! `release()` puts one back, `try_acquire()` is `acquire` that never waits and `available()` looks
//! at the count. `Barrier.new(n)` makes a reusable barrier for `n` tasks: `wait()` holds a task until
//! `n` have called it and gives `true` to the last one.
//!
//! `Atomic.new(v)` makes an atomic; its methods are called on the handle: `load`, `store`, `swap`,
//! `compare_exchange` and the `fetch_*` family. Each takes an optional last argument, a
//! `MemoryOrder`. The interpreter runs every ordering as `SeqCst`, which satisfies all of them, but
//! it checks that the ordering is one the operation accepts (a load has no `Release`, a store no
//! `Acquire`), so a program that is wrong for native code is wrong here too.

use std::sync::Arc;

use crate::interpreter::barrier::BarrierCell;
use crate::interpreter::channel::ChannelCell;
use crate::interpreter::condvar::CondvarCell;
use crate::interpreter::eval::Interpreter;
use crate::interpreter::guard::GuardCell;
use crate::interpreter::lock::{GuardMode, LockCell, LockKind};
use crate::interpreter::semaphore::SemaphoreCell;
use crate::interpreter::time as clock;
use crate::interpreter::sync_prim::{AtomicCell, AtomicOp, SyncObject};
use crate::interpreter::value::{EvalResult, Signal, TaskState, Value};

fn panic(msg: String) -> Signal {
    crate::interpreter::cancel::signal_of(msg)
}

/// Which orderings an operation accepts, as in C++ and Rust.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Load,
    Store,
    ReadModifyWrite,
}

fn check_order(method: &str, access: Access, order: &str) -> Result<(), Signal> {
    let ok = match order {
        "Relaxed" | "SeqCst" => true,
        "Acquire" => access != Access::Store,
        "Release" => access != Access::Load,
        "AcqRel"  => access == Access::ReadModifyWrite,
        other => return Err(panic(format!("`{method}` takes a `MemoryOrder`, got `{other}`"))),
    };
    if ok { Ok(()) } else { Err(panic(format!("`{method}` does not take `MemoryOrder.{order}`"))) }
}

impl<'ast> Interpreter<'ast> {
    /// `await` of the lock task of an `AsyncMutex`: take the lock here, waiting through the executor, and
    /// give the guard. With a time, the guard is one that was not taken when the time ran out first.
    pub(crate) fn await_lock(&mut self, lock: Arc<SyncObject>, within: Option<u64>) -> EvalResult {
        let guard = match within {
            None => GuardCell::acquire(&lock, GuardMode::Exclusive),
            Some(n) => GuardCell::acquire_until(&lock, GuardMode::Exclusive, clock::deadline_after(n)),
        };
        guard.map(Value::Guard).map_err(panic)
    }

    /// `Atomic.new(v)`, `Mutex.new(v)`, `RwLock.new(v)` and `AsyncMutex.new(v)`.
    pub(crate) fn sync_prim_namespace_call(&mut self, namespace: &str, name: &str, args: Vec<Value>) -> EvalResult {
        match (namespace, name, args.as_slice()) {
            ("Atomic", "new", [v]) => AtomicCell::new(v)
                .map(|c| Value::Sync(Arc::new(SyncObject::Atomic(c))))
                .map_err(panic),
            ("Mutex" | "RwLock" | "AsyncMutex", "new", [v]) => {
                let kind = match namespace {
                    "Mutex" => LockKind::Mutex,
                    "RwLock" => LockKind::RwLock,
                    _ => LockKind::AsyncMutex,
                };
                let cell = LockCell::new(kind, v, self.declared_functions).map_err(|e| {
                    panic(e.replace("cannot be sent to another task", &format!("cannot be kept in a `{namespace}`")))
                })?;
                let object = match kind {
                    LockKind::Mutex  => SyncObject::Mutex(cell),
                    LockKind::RwLock => SyncObject::RwLock(cell),
                    LockKind::AsyncMutex => SyncObject::AsyncMutex(cell),
                };
                Ok(Value::Sync(Arc::new(object)))
            }
            ("Channel", "new", []) => Ok(Value::Sync(Arc::new(SyncObject::Channel(ChannelCell::unbounded())))),
            ("Channel", "new", _) => Err(panic("`Channel.new` takes no arguments".to_string())),
            ("Channel", "bounded", [Value::Int(n)]) => ChannelCell::bounded(*n)
                .map(|c| Value::Sync(Arc::new(SyncObject::Channel(c))))
                .map_err(panic),
            ("Channel", "bounded", [other]) => {
                Err(panic(format!("`Channel.bounded` takes an int capacity, got {}", other.type_name())))
            }
            ("Channel", "bounded", _) => Err(panic("`Channel.bounded` takes one argument, the capacity".to_string())),
            ("Condvar", "new", []) => Ok(Value::Sync(Arc::new(SyncObject::Condvar(CondvarCell::new())))),
            ("Condvar", "new", _) => Err(panic("`Condvar.new` takes no arguments".to_string())),
            ("Semaphore", "new", [Value::Int(n)]) => SemaphoreCell::new(*n)
                .map(|c| Value::Sync(Arc::new(SyncObject::Semaphore(c))))
                .map_err(panic),
            ("Barrier", "new", [Value::Int(n)]) => BarrierCell::new(*n)
                .map(|c| Value::Sync(Arc::new(SyncObject::Barrier(c))))
                .map_err(panic),
            ("Semaphore" | "Barrier", "new", [other]) => {
                Err(panic(format!("`{namespace}.new` takes an int count, got {}", other.type_name())))
            }
            ("Semaphore" | "Barrier", "new", _) => Err(panic(format!("`{namespace}.new` takes one argument, the count"))),
            ("Atomic" | "Mutex" | "RwLock" | "AsyncMutex", "new", _) => Err(panic(format!("`{namespace}.new` takes one argument"))),
            _ => Err(panic(format!("'{namespace}' has no member '{name}'"))),
        }
    }

    /// A method called on a sync object.
    pub(crate) fn sync_object_method(&mut self, obj: &Arc<SyncObject>, name: &str, args: &[Value]) -> EvalResult {
        match &**obj {
            SyncObject::Atomic(cell) => atomic_method(cell, name, args),
            SyncObject::Mutex(_)  => lock_method(obj, LockKind::Mutex, name, args),
            SyncObject::RwLock(_) => lock_method(obj, LockKind::RwLock, name, args),
            SyncObject::AsyncMutex(_) => lock_method(obj, LockKind::AsyncMutex, name, args),
            SyncObject::Channel(cell) => channel_method(cell, self.declared_functions, name, args),
            SyncObject::Condvar(cell) => condvar_method(cell, self.declared_functions, name, args),
            SyncObject::Semaphore(cell) => semaphore_method(cell, name, args),
            SyncObject::Barrier(cell) => barrier_method(cell, name, args),
        }
    }
}

/// The number of arguments a method takes, or a panic that names the method.
fn expect_args(name: &str, args: &[Value], needed: usize) -> Result<(), Signal> {
    if args.len() == needed {
        return Ok(());
    }
    Err(panic(format!("`{name}` takes {needed} argument{}", if needed == 1 { "" } else { "s" })))
}

/// A method called on a condition variable.
fn condvar_method(cell: &CondvarCell, declared_functions: usize, name: &str, args: &[Value]) -> EvalResult {
    match name {
        "wait" => {
            expect_args(name, args, 1)?;
            match &args[0] {
                Value::Guard(g) => g.wait_on(cell, declared_functions).map(|_| Value::Void).map_err(panic),
                other => Err(panic(format!("`wait` takes a `MutexGuard`, got {}", other.type_name()))),
            }
        }
        // `true` when a notification released the task, `false` when the time ran out. The guard is
        // refreshed either way.
        "wait_timeout" => {
            expect_args(name, args, 2)?;
            match (&args[0], &args[1]) {
                (Value::Guard(g), Value::Duration(n)) => g
                    .wait_on_until(cell, declared_functions, Some(clock::deadline_after(*n)))
                    .map(Value::Bool)
                    .map_err(panic),
                (Value::Guard(_), other) => {
                    Err(panic(format!("`wait_timeout` takes a Duration, got {}", other.type_name())))
                }
                (other, _) => Err(panic(format!("`wait_timeout` takes a `MutexGuard`, got {}", other.type_name()))),
            }
        }
        "notify_one" => {
            expect_args(name, args, 0)?;
            cell.notify_one();
            Ok(Value::Void)
        }
        "notify_all" => {
            expect_args(name, args, 0)?;
            cell.notify_all();
            Ok(Value::Void)
        }
        _ => Err(panic(format!("no method '{name}' on Condvar"))),
    }
}

/// A method called on a semaphore.
fn semaphore_method(cell: &SemaphoreCell, name: &str, args: &[Value]) -> EvalResult {
    match name {
        "acquire" => {
            expect_args(name, args, 0)?;
            cell.acquire().map_err(|_| Signal::Cancelled)?;
            Ok(Value::Void)
        }
        "release" => {
            expect_args(name, args, 0)?;
            cell.release().map(|_| Value::Void).map_err(panic)
        }
        "try_acquire" => {
            expect_args(name, args, 0)?;
            Ok(Value::Bool(cell.try_acquire()))
        }
        // `true` when a permit was taken, `false` when the time ran out first.
        "acquire_timeout" => {
            expect_args(name, args, 1)?;
            match &args[0] {
                Value::Duration(n) => cell
                    .acquire_until(clock::deadline_after(*n))
                    .map(Value::Bool)
                    .map_err(|_| Signal::Cancelled),
                other => Err(panic(format!("`acquire_timeout` takes a Duration, got {}", other.type_name()))),
            }
        }
        "available" => {
            expect_args(name, args, 0)?;
            Ok(Value::Int(cell.available()))
        }
        _ => Err(panic(format!("no method '{name}' on Semaphore"))),
    }
}

/// A method called on a barrier.
fn barrier_method(cell: &BarrierCell, name: &str, args: &[Value]) -> EvalResult {
    match name {
        "wait" => {
            expect_args(name, args, 0)?;
            cell.wait().map(Value::Bool).map_err(|_| Signal::Cancelled)
        }
        _ => Err(panic(format!("no method '{name}' on Barrier"))),
    }
}

/// A method called on a channel.
fn channel_method(cell: &ChannelCell, declared_functions: usize, name: &str, args: &[Value]) -> EvalResult {
    let needed = match name {
        "send" => 1,
        "recv" | "try_recv" | "close" | "len" | "is_closed" => 0,
        "recv_timeout" => 1,
        _ => return Err(panic(format!("no method '{name}' on Channel"))),
    };
    if args.len() != needed {
        return Err(panic(format!(
            "`{name}` takes {needed} argument{}",
            if needed == 1 { "" } else { "s" }
        )));
    }
    match (name, args) {
        ("send", [v]) => cell.send(v, declared_functions).map(Value::Bool).map_err(panic),
        // An optional with nothing in it is `null`.
        ("recv", []) => {
            cell.recv().map(|v| v.unwrap_or(Value::Null)).map_err(|_| Signal::Cancelled)
        }
        ("try_recv", []) => Ok(cell.try_recv().unwrap_or(Value::Null)),
        // `null` when the time ran out, and when the channel is closed and empty: `is_closed` says which.
        ("recv_timeout", [Value::Duration(n)]) => {
            cell.recv_until(clock::deadline_after(*n))
                .map(|v| v.unwrap_or(Value::Null))
                .map_err(|_| Signal::Cancelled)
        }
        ("recv_timeout", [other]) => {
            Err(panic(format!("`recv_timeout` takes a Duration, got {}", other.type_name())))
        }
        ("close", []) => {
            cell.close();
            Ok(Value::Void)
        }
        ("len", []) => Ok(Value::Int(cell.len() as i64)),
        ("is_closed", []) => Ok(Value::Bool(cell.is_closed())),
        _ => unreachable!("the argument count was checked"),
    }
}

/// How a lock call takes the lock.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Take {
    /// `lock`, `read`, `write`: wait for as long as it takes.
    Wait,
    /// `try_lock`, `try_read`, `try_write`: never wait.
    Try,
    /// `lock_timeout(d)`, `read_timeout(d)`, `write_timeout(d)`: wait for at most `d`.
    Within,
}

/// `m.lock()`, `rw.read()` and `rw.write()` take the lock and give the guard. `try_*` and `*_timeout`
/// (AS5e part 2) give a guard too, one that was not taken (`GuardCell::is_untaken`) when the lock could
/// not be had at once, or in time: the `using` that binds it runs no body.
fn lock_method(obj: &Arc<SyncObject>, kind: LockKind, name: &str, args: &[Value]) -> EvalResult {
    // The lock of an `AsyncMutex` is a task: it takes the lock when it is awaited.
    if kind == LockKind::AsyncMutex && matches!(name, "lock" | "lock_timeout") {
        return async_lock_task(obj, name, args);
    }
    let (mode, take) = match (kind, name) {
        (LockKind::Mutex, "lock")          => (GuardMode::Exclusive, Take::Wait),
        (LockKind::Mutex, "try_lock")      => (GuardMode::Exclusive, Take::Try),
        (LockKind::Mutex, "lock_timeout")  => (GuardMode::Exclusive, Take::Within),
        (LockKind::AsyncMutex, "try_lock") => (GuardMode::Exclusive, Take::Try),
        (LockKind::RwLock, "read")          => (GuardMode::Read, Take::Wait),
        (LockKind::RwLock, "try_read")      => (GuardMode::Read, Take::Try),
        (LockKind::RwLock, "read_timeout")  => (GuardMode::Read, Take::Within),
        (LockKind::RwLock, "write")         => (GuardMode::Write, Take::Wait),
        (LockKind::RwLock, "try_write")     => (GuardMode::Write, Take::Try),
        (LockKind::RwLock, "write_timeout") => (GuardMode::Write, Take::Within),
        _ => return Err(panic(format!("no method '{name}' on {}", kind.name()))),
    };
    match (take, args) {
        (Take::Wait, []) => GuardCell::acquire(obj, mode).map(Value::Guard).map_err(panic),
        (Take::Try, []) => Ok(Value::Guard(GuardCell::try_acquire(obj, mode))),
        (Take::Within, [Value::Duration(n)]) => {
            GuardCell::acquire_until(obj, mode, clock::deadline_after(*n)).map(Value::Guard).map_err(panic)
        }
        (Take::Within, [other]) => {
            Err(panic(format!("`{name}` takes a Duration, got {}", other.type_name())))
        }
        (Take::Within, _) => Err(panic(format!("`{name}` takes one argument, the Duration to wait"))),
        (_, _) => Err(panic(format!("`{name}` takes no arguments"))),
    }
}

/// `m.lock()` and `m.lock_timeout(d)` of an `AsyncMutex`: a cold task that takes the lock when it is awaited.
fn async_lock_task(obj: &Arc<SyncObject>, name: &str, args: &[Value]) -> EvalResult {
    let within = match (name, args) {
        ("lock", []) => None,
        ("lock", _) => return Err(panic("`lock` takes no arguments".to_string())),
        ("lock_timeout", [Value::Duration(n)]) => Some(*n),
        ("lock_timeout", [other]) => {
            return Err(panic(format!("`lock_timeout` takes a Duration, got {}", other.type_name())));
        }
        _ => return Err(panic("`lock_timeout` takes one argument, the Duration to wait".to_string())),
    };
    let task = TaskState::Lock { lock: Arc::clone(obj), within };
    Ok(Value::Task(std::rc::Rc::new(std::cell::RefCell::new(task))))
}

fn atomic_method(cell: &AtomicCell, name: &str, args: &[Value]) -> EvalResult {
    let (needed, access) = match name {
        "load" => (0, Access::Load),
        "store" => (1, Access::Store),
        "swap" => (1, Access::ReadModifyWrite),
        "compare_exchange" => (2, Access::ReadModifyWrite),
        _ if AtomicOp::from_method(name).is_some() => (1, Access::ReadModifyWrite),
        _ => return Err(panic(format!("no method '{name}' on Atomic"))),
    };
    // The last argument is the ordering when there is one more than the operation needs.
    let operands = match args.len() {
        n if n == needed => args,
        n if n == needed + 1 => {
            match &args[needed] {
                Value::Enum { variant, .. } => check_order(name, access, variant)?,
                other => return Err(panic(format!("`{name}` takes a `MemoryOrder` last, got {}", other.type_name()))),
            }
            &args[..needed]
        }
        _ => {
            return Err(panic(format!(
                "`{name}` takes {needed} argument{}, and a `MemoryOrder` after them if one is wanted",
                if needed == 1 { "" } else { "s" }
            )))
        }
    };
    match (name, operands) {
        ("load", []) => Ok(cell.load()),
        ("store", [v]) => cell.store(v).map(|_| Value::Void).map_err(panic),
        ("swap", [v]) => cell.swap(v).map_err(panic),
        ("compare_exchange", [expected, new]) => cell.compare_exchange(expected, new).map(Value::Bool).map_err(panic),
        (method, [v]) => {
            let op = AtomicOp::from_method(method).expect("checked above");
            cell.fetch(op, v).map_err(panic)
        }
        _ => unreachable!("the argument count was checked"),
    }
}
