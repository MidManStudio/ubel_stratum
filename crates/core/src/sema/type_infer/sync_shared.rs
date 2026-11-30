// src/sema/type_infer/sync_shared.rs
//! `SyncShared<T>` in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS4c).
//!
//! A `SyncShared` keeps what it holds as plain data behind a lock, so what goes in has to be `Send`
//! (`TYPE-148`). It can be made in every tier. Besides `SyncShared.new(v)` it has three functions
//! of its own, written as calls on the namespace so that they can never hide a method of `T`:
//!
//! - `SyncShared.load(w)`: a copy of the contents, `T`.
//! - `SyncShared.store(w, v)`: replace the contents with `v`, `void`.
//! - `SyncShared.update(w, f)`: `f` gets a copy of the contents under the lock, what it gives back
//!   replaces them and is the result. `f` is `fn(T) T`.
//!
//! A field, an index or a method of `T` is reached through the handle as it is through `Unique<T>`
//! (the field arm of `infer_expr` looks through the wrapper); each is one locked step.

use super::*;

impl<'a> InferCtx<'a> {
    /// What goes into a `SyncShared` (`SyncShared.new(v)` and `SyncShared.store(w, v)`) has to be
    /// `Send`. A type that is not settled yet is let through: the run time still refuses a value that
    /// cannot be copied into the cell.
    pub(super) fn check_sync_shared_send(&mut self, what: &str, ty: TypeId, span: Span) {
        // A program that declares its own `Send` took the name over: there is no marker to ask.
        if !self.marker_defs.contains_key("Send") { return; }
        if self.marker_status("Send", ty) == Some(false) {
            let reason = format!("the value has type `{}`, which is not `Send`", self.display_type(ty));
            self.errors.add_type_error(TypeError::SyncSharedNotSend { what: what.to_string(), reason, span });
        }
    }

    /// `SyncShared.load(w)`, `SyncShared.store(w, v)` and `SyncShared.update(w, f)`.
    pub(super) fn infer_sync_shared_op<'ast>(&mut self, op: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let want = if op == "load" { 1 } else { 2 };
        let exprs: Vec<&'ast Expr<'ast>> = args.iter().map(|a| match &a.kind {
            ArgKind::Positional(e)       => *e,
            ArgKind::Named { value, .. } => *value,
        }).collect();
        if exprs.len() != want {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: want, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return self.unknown();
        }

        let handle_ty = self.infer_expr(exprs[0]);
        let handle_ty = self.default_if_int_lit(handle_ty);
        let resolved  = self.apply(handle_ty);
        let inner = match self.ctx.types.get(resolved).clone() {
            _ if resolved == TypeId::ERROR => {
                for e in &exprs[1..] { self.infer_expr(e); }
                return TypeId::ERROR;
            }
            SemaType::SyncShared(t) => t,
            SemaType::Var(_) => {
                let t = self.fresh_var();
                let handle = self.ctx.types.intern(SemaType::SyncShared(t));
                self.unify(resolved, handle, span);
                t
            }
            _ => {
                self.errors.add_type_error(TypeError::TypeMismatch {
                    expected:   "SyncShared<T>".to_string(),
                    found:      self.display_type(handle_ty),
                    span:       exprs[0].span,
                    because_of: None,
                });
                for e in &exprs[1..] { self.infer_expr(e); }
                return TypeId::ERROR;
            }
        };

        match op {
            "load" => inner,
            "store" => {
                let v = self.infer_expr(exprs[1]);
                self.unify(inner, v, exprs[1].span);
                self.check_sync_shared_send("store", v, span);
                self.void_ty()
            }
            _ => {
                let f     = self.infer_expr(exprs[1]);
                let fn_ty = self.ctx.types.insert(SemaType::Function {
                    params:        vec![inner],
                    return_type:   inner,
                    is_fallible:   false,
                    generic_arity: 0,
                    declared:      false,
                });
                self.unify(fn_ty, f, exprs[1].span);
                inner
            }
        }
    }
}
