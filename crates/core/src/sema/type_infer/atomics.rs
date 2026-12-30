// src/sema/type_infer/atomics.rs
//! The built-in synchronisation types in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS5).
//!
//! AS5a has `Atomic<T>`. It holds an integer of any width or a `bool` (`TYPE-149` for anything
//! else) and is made with `Atomic.new(v)`. Its methods are on the handle:
//!
//! | method | gives |
//! |---|---|
//! | `load()` | `T` |
//! | `store(v)` | `void` |
//! | `swap(v)` | `T`, the value before |
//! | `compare_exchange(expected, new)` | `bool`, true when it swapped |
//! | `fetch_add`, `fetch_sub`, `fetch_min`, `fetch_max` `(v)` | `T`, the value before (integers only) |
//! | `fetch_and`, `fetch_or`, `fetch_xor` `(v)` | `T`, the value before |
//!
//! Each takes a `MemoryOrder` after its arguments if one is wanted. A written ordering that the
//! operation does not accept (a load with `Release`, a store with `Acquire`) is `TYPE-150` when it
//! is spelled out as `MemoryOrder.X`; the interpreter checks the same at run time for an ordering
//! that came from a variable.

use super::*;

impl<'a> InferCtx<'a> {
    /// Can an `Atomic` hold `ty`? `Some(true)` for an integer or a `bool` (and an integer literal
    /// that is not settled yet), `Some(false)` for another type that is settled, and `None` while
    /// the type is not known (a type parameter, a variable).
    fn atomic_holds(&mut self, ty: TypeId) -> Option<bool> {
        let ty = self.apply(ty);
        if self.int_lit_var_of(ty).is_some() {
            return Some(true);
        }
        match self.ctx.types.get(ty) {
            SemaType::Int | SemaType::Uint | SemaType::Long | SemaType::Ulong
            | SemaType::I8 | SemaType::I16 | SemaType::I32 | SemaType::I64
            | SemaType::U8 | SemaType::U16 | SemaType::U32 | SemaType::U64
            | SemaType::Isize | SemaType::Usize | SemaType::Bool => Some(true),
            SemaType::Param(_) | SemaType::Var(_) | SemaType::Unknown => None,
            _ => Some(false),
        }
    }

    /// A type as a message shows it: an integer literal that nothing has settled is an `int`, as it
    /// will be, and not `?T22`.
    pub(super) fn shown(&mut self, ty: TypeId) -> String {
        self.default_literals_in(ty, 0);
        let ty = self.apply(ty);
        self.display_type(ty)
    }

    fn default_literals_in(&mut self, ty: TypeId, depth: usize) {
        if depth > 8 { return; }
        let ty = self.apply(ty);
        if let Some(var) = self.int_lit_var_of(ty) {
            self.default_int_lit_var(var);
            return;
        }
        for child in self.type_children(ty) {
            self.default_literals_in(child, depth + 1);
        }
    }

    /// `Atomic<T>` written as a type, or made by `Atomic.new`: `T` has to be an integer or a `bool`.
    pub(super) fn check_atomic_element(&mut self, ty: TypeId, span: Span) {
        if self.atomic_holds(ty) == Some(false) {
            let found = self.shown(ty);
            self.errors.add_type_error(TypeError::AtomicNotScalar { found, span });
        }
    }

    /// `Atomic.new(v)`.
    pub(super) fn infer_atomic_new<'ast>(&mut self, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if exprs.len() != 1 {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 1, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return self.unknown();
        }
        let element = self.infer_expr(exprs[0]);
        self.check_atomic_element(element, exprs[0].span);
        self.ctx.types.insert(SemaType::Sync { kind: SyncKind::Atomic, args: vec![element] })
    }

    /// A method called on a value of a built-in sync type. `None` when the receiver is not one, so
    /// that the call goes on through the checks that follow.
    pub(super) fn infer_sync_method<'ast>(
        &mut self,
        receiver_ty: TypeId,
        method:      &str,
        args:        &'ast [Arg<'ast>],
        span:        Span,
    ) -> Option<TypeId> {
        let receiver_ty = self.apply(receiver_ty);
        let (kind, targs) = match self.ctx.types.get(receiver_ty).clone() {
            SemaType::Sync { kind, args } => (kind, args),
            // `Duration` and `Instant` (AS5e) are values, not sync objects, but their methods go
            // through the same hook.
            SemaType::Duration => return Some(self.infer_duration_method(method, args, span)),
            SemaType::Instant => return Some(self.infer_instant_method(method, args, span)),
            SemaType::Bencher => return Some(self.infer_bencher_method(method, args, span)),
            _ => return None,
        };
        match kind {
            SyncKind::Atomic => Some(self.infer_atomic_method(receiver_ty, targs[0], method, args, span)),
            SyncKind::Mutex | SyncKind::RwLock | SyncKind::AsyncMutex => Some(self.infer_lock_method(kind, targs[0], method, args, span)),
            SyncKind::Channel => Some(self.infer_channel_method(targs[0], method, args, span)),
            SyncKind::Condvar => Some(self.infer_condvar_method(method, args, span)),
            SyncKind::Semaphore => Some(self.infer_semaphore_method(method, args, span)),
            SyncKind::Barrier => Some(self.infer_barrier_method(method, args, span)),
            SyncKind::Scope => Some(self.infer_scope_method(method, args, span)),
            // A guard is looked through to what it holds: its methods are the contents' methods.
            _ => None,
        }
    }

    fn infer_atomic_method<'ast>(
        &mut self,
        receiver_ty: TypeId,
        element:     TypeId,
        method:      &str,
        args:        &'ast [Arg<'ast>],
        span:        Span,
    ) -> TypeId {
        let exprs = arg_exprs(args);
        let on_bool = matches!(self.ctx.types.get(self.apply(element)), SemaType::Bool);
        let bit_op = matches!(method, "fetch_and" | "fetch_or" | "fetch_xor");
        let is_fetch = bit_op || matches!(method, "fetch_add" | "fetch_sub" | "fetch_min" | "fetch_max");
        let known = matches!(method, "load" | "store" | "swap" | "compare_exchange") || is_fetch;
        if !known || (on_bool && is_fetch && !bit_op) {
            // An integer literal that nothing settled yet is an `int` by default; say so.
            let on_type = format!("Atomic<{}>", self.shown(element));
            self.errors.add_type_error(TypeError::NoSuchMethod { method: method.to_string(), on_type, span });
            for e in &exprs { self.infer_expr(e); }
            return self.unknown();
        }

        // What the operation takes, and what it gives.
        let (needed, access, result) = match method {
            "load"             => (0, Access::Load, element),
            "store"            => (1, Access::Store, self.void_ty()),
            "compare_exchange" => (2, Access::ReadModifyWrite, self.bool_ty()),
            _                  => (1, Access::ReadModifyWrite, element),
        };
        if exprs.len() != needed && exprs.len() != needed + 1 {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: needed, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return result;
        }
        for e in &exprs[..needed] {
            let found = self.infer_expr(e);
            self.unify(element, found, e.span);
        }
        if let Some(order) = exprs.get(needed) {
            let found = self.infer_expr(order);
            if let Some(def) = self.ctx.top_level_def("MemoryOrder") {
                let want = self.ctx.types.insert(SemaType::Named { def, args: vec![] });
                self.unify(want, found, order.span);
            }
            // A written `MemoryOrder.X` is checked now; one that came from a variable at run time.
            if let ExprKind::Field { target, field } = order.kind {
                if let ExprKind::Ident("MemoryOrder") = target.kind {
                    if !access.accepts(field) && ORDERS.contains(&field) {
                        self.errors.add_type_error(TypeError::AtomicOrderNotAllowed {
                            method: method.to_string(),
                            order:  field.to_string(),
                            span:   order.span,
                        });
                    }
                }
            }
        }
        result
    }

    /// Type-check `Bencher` methods (`iter`, `iter_with_setup`, `bytes`, `elements`, `batch_size`) (TB3/TB5).
    fn infer_bencher_method<'ast>(
        &mut self,
        method: &str,
        args:   &'ast [Arg<'ast>],
        span:   Span,
    ) -> TypeId {
        let exprs = arg_exprs(args);
        match method {
            "iter" => {
                if exprs.len() != 1 {
                    self.errors.add_type_error(TypeError::ArgumentCountMismatch {
                        expected: 1,
                        found:    exprs.len(),
                        span,
                    });
                    for e in &exprs { self.infer_expr(e); }
                    return self.void_ty();
                }
                let raw_ty = self.infer_expr(exprs[0]);
                let routine_ty = self.apply(raw_ty);
                match self.ctx.types.get(routine_ty).clone() {
                    SemaType::Function { params, .. } => {
                        if !params.is_empty() {
                            self.errors.add_type_error(TypeError::ArgumentCountMismatch {
                                expected: 0,
                                found:    params.len(),
                                span:     exprs[0].span,
                            });
                        }
                    }
                    SemaType::Var(_) | SemaType::Unknown => {}
                    _ => {
                        let on_type = self.display_type(routine_ty);
                        self.errors.add_type_error(TypeError::NotCallable {
                            on_type,
                            span: exprs[0].span,
                        });
                    }
                }
                self.void_ty()
            }
            "iter_with_setup" => {
                if exprs.len() != 2 {
                    self.errors.add_type_error(TypeError::ArgumentCountMismatch {
                        expected: 2,
                        found:    exprs.len(),
                        span,
                    });
                    for e in &exprs { self.infer_expr(e); }
                    return self.void_ty();
                }
                let setup_raw = self.infer_expr(exprs[0]);
                let setup_ty = self.apply(setup_raw);
                let setup_ret = match self.ctx.types.get(setup_ty).clone() {
                    SemaType::Function { params, return_type, .. } => {
                        if !params.is_empty() {
                            self.errors.add_type_error(TypeError::ArgumentCountMismatch {
                                expected: 0,
                                found:    params.len(),
                                span:     exprs[0].span,
                            });
                        }
                        Some(return_type)
                    }
                    SemaType::Var(_) | SemaType::Unknown => None,
                    _ => {
                        let on_type = self.display_type(setup_ty);
                        self.errors.add_type_error(TypeError::NotCallable {
                            on_type,
                            span: exprs[0].span,
                        });
                        None
                    }
                };
                let routine_raw = self.infer_expr(exprs[1]);
                let routine_ty = self.apply(routine_raw);
                match self.ctx.types.get(routine_ty).clone() {
                    SemaType::Function { params, .. } => {
                        if params.len() != 1 {
                            self.errors.add_type_error(TypeError::ArgumentCountMismatch {
                                expected: 1,
                                found:    params.len(),
                                span:     exprs[1].span,
                            });
                        } else if let Some(ret_ty) = setup_ret {
                            self.unify(params[0], ret_ty, exprs[1].span);
                        }
                    }
                    SemaType::Var(_) | SemaType::Unknown => {}
                    _ => {
                        let on_type = self.display_type(routine_ty);
                        self.errors.add_type_error(TypeError::NotCallable {
                            on_type,
                            span: exprs[1].span,
                        });
                    }
                }
                self.void_ty()
            }
            "bytes" | "elements" | "batch_size" => {
                if exprs.len() != 1 {
                    self.errors.add_type_error(TypeError::ArgumentCountMismatch {
                        expected: 1,
                        found:    exprs.len(),
                        span,
                    });
                    for e in &exprs { self.infer_expr(e); }
                    return self.void_ty();
                }
                let arg_ty = self.infer_expr(exprs[0]);
                let int_ty = self.int_ty();
                self.unify(arg_ty, int_ty, exprs[0].span);
                self.void_ty()
            }
            _ => {
                self.errors.add_type_error(TypeError::NoSuchMethod {
                    method:  method.to_string(),
                    on_type: "Bencher".to_string(),
                    span,
                });
                for e in &exprs { self.infer_expr(e); }
                self.unknown()
            }
        }
    }
}

/// The orderings, as the variants of the prelude's `MemoryOrder`.
const ORDERS: [&str; 5] = ["Relaxed", "Acquire", "Release", "AcqRel", "SeqCst"];

/// Which orderings an operation accepts, as in C++ and Rust.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Load,
    Store,
    ReadModifyWrite,
}

impl Access {
    fn accepts(self, order: &str) -> bool {
        match order {
            "Acquire" => self != Access::Store,
            "Release" => self != Access::Load,
            "AcqRel"  => self == Access::ReadModifyWrite,
            _         => true,
        }
    }
}

pub(super) fn arg_exprs<'ast>(args: &'ast [Arg<'ast>]) -> Vec<&'ast Expr<'ast>> {
    args.iter().map(|a| match &a.kind {
        ArgKind::Positional(e)       => *e,
        ArgKind::Named { value, .. } => *value,
    }).collect()
}
