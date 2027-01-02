// crates/core/src/sema/type_infer/returns.rs
//! What a returned value is checked against, for `return v` and for the `return v` after `or`.

use super::*;

impl<'a> InferCtx<'a> {
    /// `value` is `None` for a `return` with nothing on its own line (a new line ends the statement, see
    /// `Parser::value_follows`), which only a function with nothing to return accepts.
    pub(super) fn check_return<'ast>(&mut self, value: Option<&'ast Expr<'ast>>, span: Span) {
        let expected = self.current_return.map(|declared| match self.ctx.types.get(declared) {
            SemaType::Fallible(inner) => *inner,
            _ => declared,
        });
        if let (Some(e), Some(expected)) = (value, expected) {
            self.hint_array_for(expected, e);
        }
        let found = match value {
            Some(e) => self.infer_expr(e),
            None => self.void_ty(),
        };
        if let Some(expected) = expected {
            self.unify_coerce(expected, found, span);
        }
    }
}
