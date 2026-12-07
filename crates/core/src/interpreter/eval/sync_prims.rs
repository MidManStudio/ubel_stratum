// src/interpreter/eval/sync_prims.rs
//! The calls of the built-in synchronisation objects (docs/ASYNC_SYNC_DESIGN.md, AS5).
//!
//! `Mutex.new(v)` and `RwLock.new(v)` make a lock; `m.lock()`, `rw.read()` and `rw.write()` take it and
//! give a guard (`interpreter/guard.rs`), waiting through the executor while it is taken.
//!
//! `Atomic.new(v)` makes an atomic; its methods are called on the handle: `load`, `store`, `swap`,
//! `compare_exchange` and the `fetch_*` family. Each takes an optional last argument, a
//! `MemoryOrder`. The interpreter runs every ordering as `SeqCst`, which satisfies all of them, but
//! it checks that the ordering is one the operation accepts (a load has no `Release`, a store no
//! `Acquire`), so a program that is wrong for native code is wrong here too.

use std::sync::Arc;

use crate::interpreter::eval::Interpreter;
use crate::interpreter::guard::GuardCell;
use crate::interpreter::lock::{GuardMode, LockCell, LockKind};
use crate::interpreter::sync_prim::{AtomicCell, AtomicOp, SyncObject};
use crate::interpreter::value::{EvalResult, Signal, Value};

fn panic(msg: String) -> Signal {
    Signal::Panic(msg)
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
    /// `Atomic.new(v)`, `Mutex.new(v)` and `RwLock.new(v)`.
    pub(crate) fn sync_prim_namespace_call(&mut self, namespace: &str, name: &str, args: Vec<Value>) -> EvalResult {
        match (namespace, name, args.as_slice()) {
            ("Atomic", "new", [v]) => AtomicCell::new(v)
                .map(|c| Value::Sync(Arc::new(SyncObject::Atomic(c))))
                .map_err(panic),
            ("Mutex" | "RwLock", "new", [v]) => {
                let kind = if namespace == "Mutex" { LockKind::Mutex } else { LockKind::RwLock };
                let cell = LockCell::new(kind, v, self.declared_functions).map_err(|e| {
                    panic(e.replace("cannot be sent to another task", &format!("cannot be kept in a `{namespace}`")))
                })?;
                let object = match kind {
                    LockKind::Mutex  => SyncObject::Mutex(cell),
                    LockKind::RwLock => SyncObject::RwLock(cell),
                };
                Ok(Value::Sync(Arc::new(object)))
            }
            ("Atomic" | "Mutex" | "RwLock", "new", _) => Err(panic(format!("`{namespace}.new` takes one argument"))),
            _ => Err(panic(format!("'{namespace}' has no member '{name}'"))),
        }
    }

    /// A method called on a sync object.
    pub(crate) fn sync_object_method(&mut self, obj: &Arc<SyncObject>, name: &str, args: &[Value]) -> EvalResult {
        match &**obj {
            SyncObject::Atomic(cell) => atomic_method(cell, name, args),
            SyncObject::Mutex(_)  => lock_method(obj, LockKind::Mutex, name, args),
            SyncObject::RwLock(_) => lock_method(obj, LockKind::RwLock, name, args),
        }
    }
}

/// `m.lock()`, `rw.read()` and `rw.write()`: take the lock, and give the guard.
fn lock_method(obj: &Arc<SyncObject>, kind: LockKind, name: &str, args: &[Value]) -> EvalResult {
    let mode = match (kind, name) {
        (LockKind::Mutex, "lock")   => GuardMode::Exclusive,
        (LockKind::RwLock, "read")  => GuardMode::Read,
        (LockKind::RwLock, "write") => GuardMode::Write,
        _ => return Err(panic(format!("no method '{name}' on {}", kind.name()))),
    };
    if !args.is_empty() {
        return Err(panic(format!("`{name}` takes no arguments")));
    }
    GuardCell::acquire(obj, mode).map(Value::Guard).map_err(panic)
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
