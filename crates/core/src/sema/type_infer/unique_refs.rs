// crates/core/src/sema/type_infer/unique_refs.rs
//! References to a `Unique<T>`, and optional ones (D32, slice S4c; docs/LOW_DESIGN.md).
//!
//! * `&Unique<T>` is accepted where `&T` is expected, and `&Unique<T>?` where `&T?` is.
//! * `or`, and a `match` binding after a `null` arm, take the `?` off: `&n.next or return 0`.
//! * `p.take()` on a `Unique<T>?` gives the box (or `null`) and leaves `null` behind, as Rust's `Option::take` does.
//!
//! The interpreter needs no types for the first two: a run-time `&` of a `Unique` is what it owns. The last one it is
//! told about through `trait_call_sites`.

use super::*;
use crate::sema::sema_context::{OPTIONAL_TAKE, REFERENCE_GET};

impl<'a> InferCtx<'a> {
    /// The reference parts of `ty`: whether it is `&mut`, its lifetime, and what it refers to.
    fn reference_parts(&self, ty: TypeId) -> Option<(bool, Option<String>, TypeId)> {
        match self.ctx.types.get(self.apply(ty)) {
            SemaType::Reference { mutable, lifetime, inner } => Some((*mutable, lifetime.clone(), self.apply(*inner))),
            _ => None,
        }
    }

    /// `X?` as `(true, X)`, anything else as `(false, ty)`.
    fn split_optional(&self, ty: TypeId) -> (bool, TypeId) {
        let ty = self.apply(ty);
        match self.ctx.types.get(ty) {
            SemaType::Optional(inner) => (true, self.apply(*inner)),
            _ => (false, ty),
        }
    }

    fn owned_by_unique(&self, ty: TypeId) -> Option<TypeId> {
        match self.ctx.types.get(ty) {
            SemaType::Unique(inner) => Some(self.apply(*inner)),
            _ => None,
        }
    }

    /// A value going into a `&T` or `&T?` slot: a reference to a `Unique<T>` will do. `true` when this settled it.
    pub(super) fn try_unique_reference(&mut self, expected: TypeId, found: TypeId, span: Span) -> bool {
        if expected.is_error() || found.is_error() { return false; }
        let Some((want_mut, _, want)) = self.reference_parts(expected) else { return false; };
        let Some((have_mut, _, have)) = self.reference_parts(found) else { return false; };
        if want_mut != have_mut { return false; }
        let (have_null, have) = self.split_optional(have);
        let Some(owned) = self.owned_by_unique(have) else { return false; };
        let (want_null, want) = self.split_optional(want);
        // A slot that says `Unique` takes it as it is, and an open type is bound to it.
        if matches!(self.ctx.types.get(want), SemaType::Unique(_) | SemaType::Var(_) | SemaType::Unknown) {
            return false;
        }
        if have_null && !want_null {
            let expected = self.display_type(expected);
            let found = self.display_type(found);
            self.errors.add_type_error(TypeError::TypeMismatch { expected, found, span, because_of: None });
            return true;
        }
        self.unify(want, owned, span);
        true
    }

    /// `&(X?)` as `&X`: what `or` gives for a reference to an optional.
    pub(super) fn unwrap_reference_optional(&mut self, ty: TypeId) -> Option<TypeId> {
        let (mutable, lifetime, inner) = self.reference_parts(ty)?;
        let (true, inner) = self.split_optional(inner) else { return None; };
        Some(self.ctx.types.insert(SemaType::Reference { mutable, lifetime, inner }))
    }

    /// A field is read through an optional `Unique` as through a `Unique`; a `null` one is a run-time panic. Any other
    /// type is given back as it is.
    pub(super) fn past_optional_unique(&self, ty: TypeId) -> TypeId {
        let behind = self.reference_parts(ty).map_or(ty, |(_, _, inner)| inner);
        let (optional, inner) = self.split_optional(behind);
        if optional && self.owned_by_unique(inner).is_some() { inner } else { ty }
    }

    /// What a `match` binding sees after a `null` arm, Rust's `Some(x)`: a reference to an optional, and an optional
    /// `Unique`, lose their `?`. Other optionals keep their type, as before.
    pub(super) fn after_null_arm(&mut self, scrutinee: TypeId) -> TypeId {
        if let Some(unwrapped) = self.unwrap_reference_optional(scrutinee) { return unwrapped; }
        let (optional, inner) = self.split_optional(scrutinee);
        if optional && self.owned_by_unique(inner).is_some() { inner } else { scrutinee }
    }

    /// `take`, `get` and `set` where the receiver is not a plain `Unique<T>` (that is `unique_builtin_method`).
    /// `None` leaves the call to the others.
    pub(super) fn optional_unique_method<'ast>(
        &mut self,
        receiver: TypeId,
        method:   &str,
        args:     &[Arg<'ast>],
        callee:   Span,
        span:     Span,
    ) -> Option<TypeId> {
        if !matches!(method, "get" | "take" | "set") { return None; }
        let receiver = self.apply(receiver);
        // Through a reference: reading is fine, but a reference has nothing to take or to replace.
        if let Some((_, _, inner)) = self.reference_parts(receiver) {
            let (_, inner) = self.split_optional(inner);
            let owned = self.owned_by_unique(inner)?;
            // The owned value's own methods come first, a collection's and a struct's alike.
            if instance::resolve_receiver(&self.ctx.types, owned).is_some() || self.declares_method(owned, method) {
                return None;
            }
            if method != "get" {
                let on_type = self.display_type(receiver);
                self.errors.add_type_error(TypeError::NoSuchMethod { method: method.to_string(), on_type, span });
                return Some(self.unknown());
            }
            self.check_method_args(&[], args, span);
            self.ctx.trait_call_sites.insert(callee, REFERENCE_GET.to_string());
            return Some(owned);
        }
        // `Option::take`. It comes before any `take` the owned struct declares, which an optional does not have.
        if method != "take" { return None; }
        let (true, inner) = self.split_optional(receiver) else { return None; };
        self.owned_by_unique(inner)?;
        self.check_method_args(&[], args, span);
        self.ctx.trait_call_sites.insert(callee, OPTIONAL_TAKE.to_string());
        Some(receiver)
    }

    /// Whether the struct `ty` declares an instance method of this name itself.
    fn declares_method(&self, ty: TypeId, method: &str) -> bool {
        match self.ctx.types.get(ty) {
            SemaType::Named { def, .. } => self.struct_methods.get(def)
                .is_some_and(|ms| ms.iter().any(|(name, m)| name == method && m.has_self)),
            _ => false,
        }
    }
}
