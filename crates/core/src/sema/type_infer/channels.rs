// src/sema/type_infer/channels.rs
//! `Channel<T>` in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS5c).
//!
//! A channel is made with `Channel.new()`, which holds any number of values, or `Channel.bounded(n)`,
//! which holds at most `n` (the capacity is an `int`). What it carries is settled by the type written
//! for it (`let c: Channel<int> = Channel.new()`) or by the first value sent. Its methods are on the
//! handle:
//!
//! | method | gives |
//! |---|---|
//! | `send(v)` | `bool`, true when the value was queued and false when the channel is closed |
//! | `recv()` | `T?`, the oldest value, or nothing once the channel is closed and empty |
//! | `try_recv()` | `T?`, as `recv` but never waits |
//! | `close()` | `void` |
//! | `len()` | `int`, how many values are queued |
//! | `is_closed()` | `bool` |
//!
//! A channel copies what it carries, so a value sent has to be `Send` (`TYPE-155`).

use super::atomics::arg_exprs;
use super::*;

impl<'a> InferCtx<'a> {
    /// What goes through a channel has to be `Send`. A type that is not settled yet is let through:
    /// the run time still refuses a value that cannot be copied.
    fn check_channel_send(&mut self, ty: TypeId, span: Span) {
        if !self.marker_defs.contains_key("Send") { return; }
        if self.marker_status("Send", ty) == Some(false) {
            let reason = format!("the value has type `{}`, which is not `Send`", self.shown(ty));
            self.errors.add_type_error(TypeError::ChannelNotSend { reason, span });
        }
    }

    fn channel_of(&mut self, element: TypeId) -> TypeId {
        self.ctx.types.insert(SemaType::Sync { kind: SyncKind::Channel, args: vec![element] })
    }

    /// `Channel.new()`.
    pub(super) fn infer_channel_new<'ast>(&mut self, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if !exprs.is_empty() {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 0, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        }
        let element = self.fresh_var();
        self.channel_of(element)
    }

    /// `Channel.bounded(n)`.
    pub(super) fn infer_channel_bounded<'ast>(&mut self, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if exprs.len() != 1 {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 1, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        } else {
            let found = self.infer_expr(exprs[0]);
            let int = self.int_ty();
            self.unify(int, found, exprs[0].span);
        }
        let element = self.fresh_var();
        self.channel_of(element)
    }

    /// A method called on a `Channel<T>`.
    pub(super) fn infer_channel_method<'ast>(
        &mut self,
        element: TypeId,
        method:  &str,
        args:    &'ast [Arg<'ast>],
        span:    Span,
    ) -> TypeId {
        let exprs = arg_exprs(args);
        let (needed, result) = match method {
            "send"                => (1, self.bool_ty()),
            "recv" | "try_recv"   => (0, self.ctx.types.insert(SemaType::Optional(element))),
            "recv_timeout"        => (1, self.ctx.types.insert(SemaType::Optional(element))),
            "close"               => (0, self.void_ty()),
            "len"                 => (0, self.int_ty()),
            "is_closed"           => (0, self.bool_ty()),
            _ => {
                let on_type = format!("Channel<{}>", self.shown(element));
                self.errors.add_type_error(TypeError::NoSuchMethod { method: method.to_string(), on_type, span });
                for e in &exprs { self.infer_expr(e); }
                return self.unknown();
            }
        };
        if exprs.len() != needed {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: needed, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return result;
        }
        if method == "send" {
            let found = self.infer_expr(exprs[0]);
            self.unify(element, found, exprs[0].span);
            self.check_channel_send(found, exprs[0].span);
        }
        if method == "recv_timeout" {
            let found = self.infer_expr(exprs[0]);
            let duration = self.duration_ty();
            self.unify(duration, found, exprs[0].span);
        }
        result
    }
}
