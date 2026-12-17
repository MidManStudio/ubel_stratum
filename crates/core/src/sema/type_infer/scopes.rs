// src/sema/type_infer/scopes.rs
//! `Task.scope()` and the handle methods of a task in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS6).
//!
//! | call | gives |
//! |---|---|
//! | `Task.scope()` | `Scope`; has to be the initializer of a `using` binding (`TYPE-156`) |
//! | `Task.cancelled()` | `bool`, true when the running task was cancelled |
//! | `s.spawn(task)` | the same `Task<T>`, started on a worker and waited for by the end of the block |
//! | `s.cancel()` | `void`; asks every task of the scope to stop |
//! | `t.cancel()` | `void`; asks the task to stop |
//! | `t.capture()` | `Task<T!>`; awaiting it gives a panic of `t` as a failure that carries the message |
//!
//! A `Scope` is neither `Send` nor `Sync` and cannot be written as a type, so it cannot be passed to a
//! function, kept in a field or taken by a task: the only code that can spawn into a scope is the block
//! that opened it. That is what lets the tasks of a scope borrow (`s.spawn(work(&x))`): the end of the
//! block waits for them, so the borrow cannot outlive `x`, and the check in `scope_borrows.rs` keeps the
//! block from changing `x` until then.

use super::atomics::arg_exprs;
use super::*;

impl<'a> InferCtx<'a> {
    /// `Task.scope()` and `Task.cancelled()`.
    pub(super) fn infer_task_namespace_call<'ast>(
        &mut self,
        member: &str,
        args:   &'ast [Arg<'ast>],
        span:   Span,
    ) -> TypeId {
        let exprs = arg_exprs(args);
        if !exprs.is_empty() {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 0, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        }
        if member == "cancelled" {
            return self.bool_ty();
        }
        if !self.using_inits.contains(&span) {
            self.errors.add_type_error(TypeError::ScopeNotInUsing { span });
        }
        self.ctx.types.insert(SemaType::Sync { kind: SyncKind::Scope, args: Vec::new() })
    }

    /// A method called on a `Scope`.
    pub(super) fn infer_scope_method<'ast>(&mut self, method: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        match method {
            "spawn" => self.infer_task_spawn(args, span, true),
            "cancel" => {
                let exprs = arg_exprs(args);
                if !exprs.is_empty() {
                    self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 0, found: exprs.len(), span });
                    for e in &exprs { self.infer_expr(e); }
                }
                self.void_ty()
            }
            _ => {
                self.errors.add_type_error(TypeError::NoSuchMethod {
                    method:  method.to_string(),
                    on_type: "Scope".to_string(),
                    span,
                });
                for e in arg_exprs(args) { self.infer_expr(e); }
                self.unknown()
            }
        }
    }

    /// `t.cancel()` and `t.capture()` on a `Task<inner>`.
    pub(super) fn infer_task_handle_method<'ast>(
        &mut self,
        method: &str,
        inner:  TypeId,
        args:   &'ast [Arg<'ast>],
        span:   Span,
    ) -> TypeId {
        let exprs = arg_exprs(args);
        if !exprs.is_empty() {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 0, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        }
        if method == "cancel" {
            return self.void_ty();
        }
        // A task that already gives a `T!` keeps its type: the panic joins the failure.
        let resolved = self.apply(inner);
        let failing = match self.ctx.types.get(resolved) {
            SemaType::Fallible(_) => resolved,
            _ => self.ctx.types.insert(SemaType::Fallible(inner)),
        };
        self.ctx.types.insert(SemaType::Task(failing))
    }
}
