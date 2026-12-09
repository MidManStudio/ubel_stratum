// crates/core/src/builtins/instance/ptr_methods.rs
//! Instance methods on `Ptr<T>`, a raw C pointer (docs/FFI_DESIGN.md, slice 2).
//!
//! A pointer exists only in a native build: `List<T>.as_ptr()` and the extern fns that take or give one are compiled
//! by `ubel build`, and `ubel run` refuses a program that uses them. So there is no implementation here, only what sema
//! needs to type a call: the names and what they give back.

pub const METHOD_NAMES: &[&str] = &["is_null"];

pub const HIGH_ONLY: &[&str] = &[];

/// `(return shape, arity)` for sema, see `instance::MethodReturn`.
pub fn signature(name: &str) -> Option<(crate::builtins::instance::MethodReturn, usize)> {
    use crate::builtins::instance::MethodReturn as R;
    Some(match name {
        "is_null" => (R::Bool, 0),
        _ => return None,
    })
}
