// src/sema/type_infer/waits.rs
//! `Condvar`, `Semaphore` and `Barrier` in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS5d).
//!
//! None of the three takes a type argument and none holds a value of the program's, so each is `Send`
//! and `Sync` with no condition and there is no `Send` check to make (`TYPE-108` is what `Barrier<int>`
//! gets, as for any built-in type that is given an argument it does not take).
//!
//! | made by | type |
//! |---|---|
//! | `Condvar.new()` | `Condvar` |
//! | `Semaphore.new(n)` | `Semaphore`, `n` an `int` count of permits |
//! | `Barrier.new(n)` | `Barrier`, `n` an `int` count of tasks |
//!
//! | method | gives |
//! |---|---|
//! | `cv.wait(g)` | `void`; `g` has to be a `MutexGuard<T>` of any `T` |
//! | `cv.notify_one()`, `cv.notify_all()` | `void` |
//! | `s.acquire()`, `s.release()` | `void` |
//! | `s.try_acquire()` | `bool`, true when a permit was taken |
//! | `s.available()` | `int` |
//! | `b.wait()` | `bool`, true for the one task that arrived last in the round |
//!
//! A `Condvar` waits with a `MutexGuard` and no other guard, so an argument of another type is a
//! mismatch. `cv.wait(g)` changes the contents that `g` shows (they are refreshed after the wait), so
//! the guard is passed as it is and the type of `g` does not change.

use super::atomics::arg_exprs;
use super::*;

impl<'a> InferCtx<'a> {
    fn plain_sync(&mut self, kind: SyncKind) -> TypeId {
        self.ctx.types.insert(SemaType::Sync { kind, args: Vec::new() })
    }

    /// `Condvar.new()`.
    pub(super) fn infer_condvar_new<'ast>(&mut self, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if !exprs.is_empty() {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 0, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        }
        self.plain_sync(SyncKind::Condvar)
    }

    /// `Semaphore.new(n)` and `Barrier.new(n)`: one `int`.
    pub(super) fn infer_counted_new<'ast>(&mut self, name: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let kind = if name == "Semaphore" { SyncKind::Semaphore } else { SyncKind::Barrier };
        let exprs = arg_exprs(args);
        if exprs.len() != 1 {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 1, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        } else {
            let found = self.infer_expr(exprs[0]);
            let int = self.int_ty();
            self.unify(int, found, exprs[0].span);
        }
        self.plain_sync(kind)
    }

    /// Say that `method` is not one of `on_type`, and still look at the arguments.
    fn no_such_wait_method<'ast>(&mut self, on_type: &str, method: &str, exprs: &[&'ast Expr<'ast>], span: Span) -> TypeId {
        self.errors.add_type_error(TypeError::NoSuchMethod {
            method:  method.to_string(),
            on_type: on_type.to_string(),
            span,
        });
        for e in exprs { self.infer_expr(e); }
        self.unknown()
    }

    /// A method called on a `Condvar`.
    pub(super) fn infer_condvar_method<'ast>(&mut self, method: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        let needed = match method {
            "wait" => 1,
            "wait_timeout" => 2,
            "notify_one" | "notify_all" => 0,
            _ => return self.no_such_wait_method("Condvar", method, &exprs, span),
        };
        let result = if method == "wait_timeout" { self.bool_ty() } else { self.void_ty() };
        if exprs.len() != needed {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: needed, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return result;
        }
        if method == "wait" || method == "wait_timeout" {
            let found = self.infer_expr(exprs[0]);
            let held = self.fresh_var();
            let guard = self.ctx.types.insert(SemaType::Sync { kind: SyncKind::MutexGuard, args: vec![held] });
            self.unify(guard, found, exprs[0].span);
        }
        if method == "wait_timeout" {
            let found = self.infer_expr(exprs[1]);
            let duration = self.duration_ty();
            self.unify(duration, found, exprs[1].span);
        }
        result
    }

    /// A method called on a `Semaphore`.
    pub(super) fn infer_semaphore_method<'ast>(&mut self, method: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        let (needed, result) = match method {
            "acquire" | "release" => (0, self.void_ty()),
            "try_acquire"         => (0, self.bool_ty()),
            "available"           => (0, self.int_ty()),
            "acquire_timeout"     => (1, self.bool_ty()),
            _ => return self.no_such_wait_method("Semaphore", method, &exprs, span),
        };
        if exprs.len() != needed {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: needed, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return result;
        }
        if method == "acquire_timeout" {
            let found = self.infer_expr(exprs[0]);
            let duration = self.duration_ty();
            self.unify(duration, found, exprs[0].span);
        }
        result
    }

    /// A method called on a `Barrier`.
    pub(super) fn infer_barrier_method<'ast>(&mut self, method: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if method != "wait" {
            return self.no_such_wait_method("Barrier", method, &exprs, span);
        }
        if !exprs.is_empty() {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 0, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        }
        self.bool_ty()
    }
}
