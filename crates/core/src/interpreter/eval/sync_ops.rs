// src/interpreter/eval/sync_ops.rs
//! Reaching what is inside a `SyncShared<T>` (docs/ASYNC_SYNC_DESIGN.md, AS4c).
//!
//! Every way in takes the lock of the cell (`interpreter/sync_cell.rs`), builds a private copy of
//! the contents, works on the copy, and puts the copy back when the work may have changed it:
//!
//! - `w.field`, `w[i]` read a copy of that part. One lock, one read.
//! - `w.field = v`, `w[i] = v` are one locked write.
//! - `w.field += v` is one locked step: read, combine and write happen under one lock, so no other
//!   task can slip in between. `w.field = w.field + v` is two locks and can lose an update.
//! - `w.method(args)` and `w.field.method(args)` run the method on the private copy under one lock,
//!   so a whole method is one locked step. `SyncShared.update(w, f)` is the same for a closure.
//! - `SyncShared.load(w)` copies the contents out, `SyncShared.store(w, v)` replaces them.
//!
//! A path that goes through a handle (`w.items.push(4)`, `w.inner.n = 5`) is found by `eval_place`
//! before anything is read, so the whole path runs inside the lock. When the copy holds another
//! handle (`outer.inner.n = 5`), the lock of the outer cell is let go first and the rest of the
//! path runs under the lock of the inner one: only one lock is held at a time.
//!
//! A step that panics, or fails with something other than `fail`, leaves the contents as they were.
//! The lock is always let go.

use std::sync::Arc;

use crate::ast::common::Span;
use crate::ast::expressions::Expr;
use crate::ast::expressions::ExprKind;
use crate::interpreter::eval::expr::{dispatch_method, eval_expr, get_field, index_read, index_write, set_field};
use crate::interpreter::eval::Interpreter;
use crate::interpreter::sync_cell::SyncCell;
use crate::interpreter::value::{EvalResult, Signal, Value};

/// A nested handle may hold another handle, which may hold another. This many is more than any
/// program means, and fewer than a cycle takes to find.
const MAX_NESTING: usize = 64;

/// One step of a path that goes into the contents of a handle.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    Field(String),
    Index(Value),
}

/// An expression that names a place, as far as it has been followed: either a plain value, or a
/// path that starts at a handle and has not been read yet.
pub(crate) enum Place {
    Plain(Value),
    Handle { cell: Arc<SyncCell>, steps: Vec<Step> },
}

/// The handle `v` is, or is wrapped in (`Unique`, `Shared`).
pub(crate) fn handle_of(v: &Value) -> Option<Arc<SyncCell>> {
    match v {
        Value::SyncShared(cell) => Some(Arc::clone(cell)),
        Value::Unique(inner)    => handle_of(inner),
        Value::Shared(rc)       => handle_of(&rc.borrow()),
        _                       => None,
    }
}

/// Follow `expr` as far as it is a chain of field and index accesses, evaluating each part once.
/// The first handle on the way turns the rest of the chain into steps instead of reads.
pub(crate) fn eval_place<'ast>(interp: &mut Interpreter<'ast>, expr: &'ast Expr<'ast>) -> Result<Place, Signal> {
    match &expr.kind {
        // `EnumName.Variant` is a value, not a field of something.
        ExprKind::Field { target, field } if !names_an_enum(interp, target) => {
            Ok(match eval_place(interp, target)? {
                Place::Handle { cell, mut steps } => {
                    steps.push(Step::Field(field.to_string()));
                    Place::Handle { cell, steps }
                }
                Place::Plain(v) => match handle_of(&v) {
                    Some(cell) => Place::Handle { cell, steps: vec![Step::Field(field.to_string())] },
                    None       => Place::Plain(get_field(v, field)?),
                },
            })
        }
        ExprKind::Index { target, index } => {
            let base = eval_place(interp, target)?;
            let idx  = eval_expr(interp, index)?;
            Ok(match base {
                Place::Handle { cell, mut steps } => {
                    steps.push(Step::Index(idx));
                    Place::Handle { cell, steps }
                }
                Place::Plain(v) => match handle_of(&v) {
                    Some(cell) => Place::Handle { cell, steps: vec![Step::Index(idx)] },
                    None       => Place::Plain(index_read(interp, v, idx)?),
                },
            })
        }
        _ => Ok(Place::Plain(eval_expr(interp, expr)?)),
    }
}

fn names_an_enum<'ast>(interp: &Interpreter<'ast>, target: &Expr<'ast>) -> bool {
    match &target.kind {
        ExprKind::Ident(name) => interp.enum_table.contains_key(interp.canonical_type(name)),
        _ => false,
    }
}

/// What walking part of a path found.
enum Reach {
    /// The value at the end of the steps.
    Value(Value),
    /// The path goes into another handle at this step: the steps from there on are its.
    Handle(Arc<SyncCell>, usize),
}

fn refuse(why: String) -> Signal {
    Signal::Panic(format!(
        "{}", why.replace("cannot be sent to another task", "cannot be kept in a `SyncShared`")
    ))
}

fn read_step<'ast>(interp: &mut Interpreter<'ast>, from: Value, step: &Step) -> EvalResult {
    match step {
        Step::Field(name) => get_field(from, name),
        Step::Index(idx)  => index_read(interp, from, idx.clone()),
    }
}

fn write_step<'ast>(interp: &mut Interpreter<'ast>, into: Value, step: &Step, value: Value) -> EvalResult {
    match step {
        Step::Field(name) => set_field(into, name, value),
        Step::Index(idx)  => index_write(interp, into, idx.clone(), value),
    }
}

impl<'ast> Interpreter<'ast> {
    // ── The static functions ─────────────────────────────────────

    /// `SyncShared.new(v)`, `.load(w)`, `.store(w, v)` and `.update(w, f)`.
    pub(crate) fn sync_namespace_call(&mut self, name: &str, args: Vec<Value>) -> EvalResult {
        match (name, args.as_slice()) {
            ("new",    [v])    => self.sync_new(v),
            ("load",   [w])    => self.sync_load(w),
            ("store",  [w, v]) => self.sync_store(w, v),
            ("update", [w, f]) => self.sync_update(w, f),
            ("new" | "load", _)    => Err(Signal::Panic(format!("`SyncShared.{name}` takes one argument"))),
            ("store" | "update", _) => Err(Signal::Panic(format!("`SyncShared.{name}` takes two arguments"))),
            _ => Err(Signal::Panic(format!("'SyncShared' has no member '{name}'"))),
        }
    }

    fn sync_new(&mut self, value: &Value) -> EvalResult {
        SyncCell::new(value, self.declared_functions).map(Value::SyncShared).map_err(refuse)
    }

    fn handle_arg(what: &str, w: &Value) -> Result<Arc<SyncCell>, Signal> {
        handle_of(w).ok_or_else(|| Signal::Panic(format!("`SyncShared.{what}` takes a `SyncShared`, got {}", w.type_name())))
    }

    fn sync_load(&mut self, w: &Value) -> EvalResult {
        let cell  = Self::handle_arg("load", w)?;
        let guard = cell.lock().map_err(crate::interpreter::cancel::signal_of)?;
        Ok(guard.load())
    }

    fn sync_store(&mut self, w: &Value, value: &Value) -> EvalResult {
        let cell      = Self::handle_arg("store", w)?;
        let mut guard = cell.lock().map_err(crate::interpreter::cancel::signal_of)?;
        guard.put(value, self.declared_functions).map_err(refuse)?;
        Ok(Value::Void)
    }

    /// The contents go to the closure, and what it gives back replaces them and is the result.
    fn sync_update(&mut self, w: &Value, f: &Value) -> EvalResult {
        let cell = Self::handle_arg("update", w)?;
        let Value::Function(id) = f else {
            return Err(Signal::Panic(format!("`SyncShared.update` takes a function, got {}", f.type_name())));
        };
        let mut guard = cell.lock().map_err(crate::interpreter::cancel::signal_of)?;
        let next = self.call_function(*id, &[guard.load()])?;
        guard.put(&next, self.declared_functions).map_err(refuse)?;
        Ok(next)
    }

    // ── Paths ────────────────────────────────────────────────────

    fn walk(&mut self, root: Value, steps: &[Step]) -> Result<Reach, Signal> {
        let mut cur = root;
        for (at, step) in steps.iter().enumerate() {
            if let Some(cell) = handle_of(&cur) { return Ok(Reach::Handle(cell, at)); }
            cur = read_step(self, cur, step)?;
        }
        Ok(Reach::Value(cur))
    }

    /// `w.a.b = v` and `w[i] = v`: one locked write.
    pub(crate) fn sync_set_path(&mut self, cell: &Arc<SyncCell>, steps: Vec<Step>, value: Value) -> EvalResult {
        let mut cell = Arc::clone(cell);
        let mut from = 0usize;
        for _ in 0..MAX_NESTING {
            let rest = &steps[from..];
            let mut guard = cell.lock().map_err(crate::interpreter::cancel::signal_of)?;
            let root = guard.load();
            let Some((last, parent_steps)) = rest.split_last() else {
                guard.put(&value, self.declared_functions).map_err(refuse)?;
                return Ok(Value::Void);
            };
            let next = match self.walk(root.clone(), parent_steps)? {
                Reach::Handle(next, at) => Some((next, at)),
                Reach::Value(parent) => match handle_of(&parent) {
                    Some(next) => Some((next, parent_steps.len())),
                    None => {
                        write_step(self, parent, last, value)?;
                        guard.put(&root, self.declared_functions).map_err(refuse)?;
                        return Ok(Value::Void);
                    }
                },
            };
            drop(guard);
            let (next, at) = next.expect("only a handle reaches here");
            cell = next;
            from += at;
        }
        Err(Signal::Panic("`SyncShared` values are nested too deeply, or one holds itself".into()))
    }

    /// `w.a.b += v`: read, combine and write under one lock. `combine` gets the current value.
    pub(crate) fn sync_modify_path(
        &mut self,
        cell:    &Arc<SyncCell>,
        steps:   Vec<Step>,
        combine: &mut dyn FnMut(&mut Self, Value) -> EvalResult,
    ) -> EvalResult {
        let mut cell = Arc::clone(cell);
        let mut from = 0usize;
        for _ in 0..MAX_NESTING {
            let rest = &steps[from..];
            let mut guard = cell.lock().map_err(crate::interpreter::cancel::signal_of)?;
            let root = guard.load();
            let Some((last, parent_steps)) = rest.split_last() else {
                let new = combine(self, root)?;
                guard.put(&new, self.declared_functions).map_err(refuse)?;
                return Ok(Value::Void);
            };
            let next = match self.walk(root.clone(), parent_steps)? {
                Reach::Handle(next, at) => Some((next, at)),
                Reach::Value(parent) => match handle_of(&parent) {
                    Some(next) => Some((next, parent_steps.len())),
                    None => {
                        let current = read_step(self, parent.clone(), last)?;
                        let new     = combine(self, current)?;
                        write_step(self, parent, last, new)?;
                        guard.put(&root, self.declared_functions).map_err(refuse)?;
                        return Ok(Value::Void);
                    }
                },
            };
            drop(guard);
            let (next, at) = next.expect("only a handle reaches here");
            cell = next;
            from += at;
        }
        Err(Signal::Panic("`SyncShared` values are nested too deeply, or one holds itself".into()))
    }

    /// `w.method(args)` and `w.a.method(args)`: the method runs on the private copy under one lock.
    /// What it changed is kept when it returns, or fails with `fail`; a panic discards it.
    pub(crate) fn sync_method(
        &mut self,
        cell:        &Arc<SyncCell>,
        steps:       Vec<Step>,
        method_name: &str,
        args:        Vec<Value>,
        callee_span: Span,
    ) -> EvalResult {
        let mut cell = Arc::clone(cell);
        let mut from = 0usize;
        for _ in 0..MAX_NESTING {
            let rest = &steps[from..];
            let mut guard = cell.lock().map_err(crate::interpreter::cancel::signal_of)?;
            let root = guard.load();
            let next = match self.walk(root.clone(), rest)? {
                Reach::Handle(next, at) => Some((next, at)),
                Reach::Value(receiver) => match handle_of(&receiver) {
                    Some(next) if !rest.is_empty() || !Arc::ptr_eq(&next, &cell) => Some((next, rest.len())),
                    _ => {
                        let result = dispatch_method(self, receiver, &args, method_name, callee_span);
                        if matches!(result, Ok(_) | Err(Signal::Fail(_))) {
                            guard.put(&root, self.declared_functions).map_err(refuse)?;
                        }
                        return result;
                    }
                },
            };
            drop(guard);
            let (next, at) = next.expect("only a handle reaches here");
            cell = next;
            from += at;
        }
        Err(Signal::Panic("`SyncShared` values are nested too deeply, or one holds itself".into()))
    }
}
