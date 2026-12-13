// src/sema/type_infer/time.rs
//! `Duration` and `Instant` in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS5e).
//!
//! Both are plain values, copied like an `int`, `Send` and `Sync`, and take no type argument
//! (`TYPE-108` is what `Duration<int>` gets, as for any built-in type given an argument it does not
//! take). They can be made and used in every tier.
//!
//! | made by | type |
//! |---|---|
//! | `Duration.secs(n)`, `.millis(n)`, `.micros(n)`, `.nanos(n)` | `Duration`, `n` an `int` of at least 0 |
//! | `Duration.zero()` | `Duration` |
//! | `Instant.now()` | `Instant` |
//!
//! | method | gives |
//! |---|---|
//! | `d.as_secs()`, `d.as_millis()`, `d.as_micros()`, `d.as_nanos()` | `int`, whole units, the rest dropped |
//! | `d.as_secs_double()` | `double`, with the fraction |
//! | `d.is_zero()` | `bool` |
//! | `i.elapsed()` | `Duration`, the time since `i` |
//!
//! | operator | gives |
//! |---|---|
//! | `Duration + Duration`, `Duration - Duration` | `Duration` |
//! | `Duration * int`, `Duration / int` | `Duration` |
//! | `Instant + Duration`, `Instant - Duration` | `Instant` |
//! | `Instant - Instant` | `Duration` |
//! | `==` `!=` `<` `<=` `>` `>=` on two of the same type | `bool` |
//!
//! Any other operator on one of the two types is `TYPE-139`, and an operand of the wrong type is the
//! usual mismatch (`TYPE-101`). A result below zero (a `Duration` subtraction, an `Instant` minus a
//! later one) cannot be seen here and is a run-time panic.

use super::atomics::arg_exprs;
use super::*;

/// What an operand of an arithmetic operator is, for the table above.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeOperand {
    Duration,
    Instant,
    Other,
}

impl<'a> InferCtx<'a> {
    pub(super) fn duration_ty(&mut self) -> TypeId {
        self.ctx.types.intern(SemaType::Duration)
    }

    fn instant_ty(&mut self) -> TypeId {
        self.ctx.types.intern(SemaType::Instant)
    }

    fn time_operand(&mut self, ty: TypeId) -> TimeOperand {
        let t = self.peel_wrappers(ty);
        let t = self.apply(t);
        match self.ctx.types.get(t) {
            SemaType::Duration => TimeOperand::Duration,
            SemaType::Instant => TimeOperand::Instant,
            _ => TimeOperand::Other,
        }
    }

    /// Check the argument count, still looking at the arguments when it is wrong.
    fn time_arg_count<'ast>(&mut self, exprs: &[&'ast Expr<'ast>], expected: usize, span: Span) -> bool {
        if exprs.len() == expected {
            return true;
        }
        self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected, found: exprs.len(), span });
        for e in exprs { self.infer_expr(e); }
        false
    }

    fn no_such_time_member<'ast>(&mut self, on_type: &str, member: &str, exprs: &[&'ast Expr<'ast>], span: Span) -> TypeId {
        self.errors.add_type_error(TypeError::NoSuchMethod {
            method:  member.to_string(),
            on_type: on_type.to_string(),
            span,
        });
        for e in exprs { self.infer_expr(e); }
        self.unknown()
    }

    /// `Duration.secs(n)` and its kin, `Duration.zero()` and `Instant.now()`.
    pub(super) fn infer_time_ctor<'ast>(&mut self, namespace: &str, member: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if namespace == "Instant" {
            if member != "now" {
                return self.no_such_time_member("Instant", member, &exprs, span);
            }
            self.time_arg_count(&exprs, 0, span);
            return self.instant_ty();
        }
        match member {
            "secs" | "millis" | "micros" | "nanos" => {
                if self.time_arg_count(&exprs, 1, span) {
                    let found = self.infer_expr(exprs[0]);
                    let int = self.int_ty();
                    self.unify(int, found, exprs[0].span);
                }
            }
            "zero" => {
                self.time_arg_count(&exprs, 0, span);
            }
            _ => return self.no_such_time_member("Duration", member, &exprs, span),
        }
        self.duration_ty()
    }

    /// A method called on a `Duration`.
    pub(super) fn infer_duration_method<'ast>(&mut self, method: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        let result = match method {
            "as_secs" | "as_millis" | "as_micros" | "as_nanos" => self.int_ty(),
            "as_secs_double" => self.ctx.types.intern(SemaType::Double),
            "is_zero" => self.bool_ty(),
            _ => return self.no_such_time_member("Duration", method, &exprs, span),
        };
        self.time_arg_count(&exprs, 0, span);
        result
    }

    /// A method called on an `Instant`.
    pub(super) fn infer_instant_method<'ast>(&mut self, method: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let exprs = arg_exprs(args);
        if method != "elapsed" {
            return self.no_such_time_member("Instant", method, &exprs, span);
        }
        self.time_arg_count(&exprs, 0, span);
        self.duration_ty()
    }

    /// `TYPE-139` for an operator that the type does not have.
    fn time_operator_not_supported(&mut self, op: BinOp, shown: TypeId, span: Span) -> TypeId {
        let shown = self.apply(shown);
        let on_type = self.display_type(shown);
        let text = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            _ => "this operator",
        };
        self.errors.add_type_error(TypeError::OperatorNotSupported { op: text, on_type, span });
        self.unknown()
    }

    /// The type of `lhs op rhs` when either side is a `Duration` or an `Instant`. `None` when neither
    /// is, so that the other checks go on as before.
    pub(super) fn time_binop(&mut self, op: BinOp, lhs: TypeId, rhs: TypeId, span: Span) -> Option<TypeId> {
        use TimeOperand::*;
        let (l, r) = (self.time_operand(lhs), self.time_operand(rhs));
        if l == Other && r == Other {
            return None;
        }
        // Comparisons need both sides to be the same type: the general arms do that and say which
        // types are orderable.
        if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            return None;
        }
        let result = match (op, l, r) {
            (BinOp::Add, Duration, Duration) | (BinOp::Sub, Duration, Duration) => self.duration_ty(),
            (BinOp::Add, Instant, Duration) | (BinOp::Sub, Instant, Duration) => self.instant_ty(),
            (BinOp::Sub, Instant, Instant) => self.duration_ty(),
            (BinOp::Mul, Duration, _) | (BinOp::Div, Duration, _) => {
                let int = self.int_ty();
                self.unify(int, rhs, span);
                self.duration_ty()
            }
            // An `Instant` cannot be added to another, multiplied or divided, and a `Duration` has no
            // `Instant` to go with: say so for the type that is known, not as a mismatch.
            (BinOp::Add, Instant, Instant) | (BinOp::Mul, Instant, _) | (BinOp::Div, Instant, _) => {
                return Some(self.time_operator_not_supported(op, lhs, span));
            }
            (BinOp::Add, _, _) | (BinOp::Sub, _, _) | (BinOp::Mul, _, _) | (BinOp::Div, _, _) => {
                // Two operands that do not go together: the usual mismatch, for the type on the left.
                self.unify(lhs, rhs, span);
                return Some(self.unknown());
            }
            _ => {
                let shown = if l != Other { lhs } else { rhs };
                return Some(self.time_operator_not_supported(op, shown, span));
            }
        };
        Some(result)
    }
}
