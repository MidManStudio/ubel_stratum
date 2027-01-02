// crates/core/src/interpreter/eval/unique_ops.rs
//! The run time of `Unique<T>?` and of a reference to a `Unique` (D32, slice S4c).
//!
//! A reference has no representation of its own here, so a reference to a `Unique<T>` is what the `Unique` owns, which
//! is what sema lets it be used as (`sema/type_infer/unique_refs.rs`).

use crate::ast::common::Span;
use crate::ast::expressions::{Expr, ExprKind};
use crate::interpreter::eval::expr::{eval_expr, get_field, index_read, index_write, set_field, write_lvalue};
use crate::interpreter::eval::Interpreter;
use crate::interpreter::value::{EvalResult, Value};
use crate::sema::sema_context::{OPTIONAL_TAKE, REFERENCE_GET};

/// `&` of this value.
pub(super) fn borrowed(value: Value) -> Value {
    match value {
        Value::Unique(owned) => *owned,
        other => other,
    }
}

/// `take()` on a `Unique<T>?`, and `get()` through a reference, which sema marks in `trait_call_sites`. `None` is an
/// ordinary method call.
pub(super) fn marked_call<'ast>(
    interp:    &mut Interpreter<'ast>,
    receiver:  &'ast Expr<'ast>,
    call_site: Span,
) -> Option<EvalResult> {
    match interp.trait_call_sites.get(&call_site)?.as_str() {
        OPTIONAL_TAKE => Some(take_optional(interp, receiver)),
        // The reference already is what the `Unique` owns, so there is nothing left to do.
        REFERENCE_GET => Some(eval_expr(interp, receiver)),
        _ => None,
    }
}

/// `Option::take`: the value moves out and `null` stays where it was. The parts of the place are evaluated once.
fn take_optional<'ast>(interp: &mut Interpreter<'ast>, place: &'ast Expr<'ast>) -> EvalResult {
    match &place.kind {
        ExprKind::Field { target, field } => {
            let holder = eval_expr(interp, target)?;
            let value = get_field(holder.clone(), field)?;
            set_field(holder, field, Value::Null)?;
            Ok(value)
        }
        ExprKind::Index { target, index } => {
            let collection = eval_expr(interp, target)?;
            let at = eval_expr(interp, index)?;
            let value = index_read(interp, collection.clone(), at.clone())?;
            index_write(interp, collection, at, Value::Null)?;
            Ok(value)
        }
        ExprKind::Ident(_) | ExprKind::Deref(_) => {
            let value = eval_expr(interp, place)?;
            write_lvalue(interp, place, Value::Null)?;
            Ok(value)
        }
        // A temporary has no place to leave `null` in.
        _ => eval_expr(interp, place),
    }
}
