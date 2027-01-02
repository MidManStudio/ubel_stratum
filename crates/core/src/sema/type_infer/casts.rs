// src/sema/type_infer/casts.rs
//! Which casts `as` may do (`TYPE-159`).
//!
//! A cast is legal when it gives a real value of the target type: a number from a number, `bool` or
//! `char`, an integer parsed from a `string`, a `char` from a `u8`, any value as a `string`, a value as
//! a trait object (or as one of a supertrait), and the pointer and handle casts of the FFI. Every other
//! pair would stop the program when it runs, or hand the old value on under the new type, so it is
//! refused here.
//!
//! The casts are collected while bodies are inferred and judged afterwards, because the type of the
//! value being cast is often not known until the rest of the function has been seen.

use std::collections::HashSet;

use super::*;

/// One `x as T`, as inference met it.
pub(super) struct CastSite {
    pub(super) from: TypeId,
    pub(super) to:   TypeId,
    /// The value is written as an integer from 0 to 255, which makes it a byte.
    pub(super) byte_literal: bool,
    pub(super) span: Span,
}

/// What a type is to `as`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CastKind {
    Int,
    /// `u8`, the one integer that is always a `char`.
    Byte,
    Float,
    Bool,
    Char,
    Str,
    /// A `Ptr<T>` or an `extern type` handle. The native backend judges these
    /// casts, as the FFI design has it.
    Pointer,
    Null,
    /// Not known, or already reported: not judged.
    Unknown,
    Other,
}

impl<'a> InferCtx<'a> {
    /// Report every collected cast that is not legal. `program` supplies the
    /// `extern type` names, which sema otherwise sees as empty structs.
    pub(super) fn check_casts(&mut self, program: &Program<'_>) {
        let handles: HashSet<&str> = program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Struct(s) if s.attributes.iter().any(|a| a.name == "extern") => Some(s.name),
                _ => None,
            })
            .collect();
        for site in std::mem::take(&mut self.casts) {
            let from = self.zonk(site.from, 0);
            let to = self.zonk(site.to, 0);
            if self.cast_is_legal(from, to, site.byte_literal, &handles) {
                continue;
            }
            let help = self.cast_help(from, to, &handles);
            let error = TypeError::InvalidCast {
                from: self.display_type(from),
                to:   self.display_type(to),
                help: help.map(str::to_string),
                span: site.span,
            };
            self.errors.add_type_error(error);
        }
    }

    /// `ty` without the references around it: a cast reads the value.
    fn behind_references(&self, mut ty: TypeId) -> TypeId {
        loop {
            if ty == TypeId::ERROR {
                return ty;
            }
            ty = match self.ctx.types.get(ty) {
                SemaType::Reference { inner, .. }
                | SemaType::ArenaRef { inner, .. }
                | SemaType::PoolRef { inner, .. }
                | SemaType::OwnedRef { inner, .. } => *inner,
                SemaType::GcRef(inner) | SemaType::Fallible(inner) => *inner,
                _ => return ty,
            };
        }
    }

    fn cast_kind(&self, ty: TypeId, handles: &HashSet<&str>) -> CastKind {
        if ty == TypeId::ERROR {
            return CastKind::Unknown;
        }
        if self.int_lit_var_of(ty).is_some() {
            return CastKind::Int;
        }
        match self.ctx.types.get(ty) {
            SemaType::U8 => CastKind::Byte,
            SemaType::Int | SemaType::Uint | SemaType::Long | SemaType::Ulong
            | SemaType::I8 | SemaType::I16 | SemaType::I32 | SemaType::I64
            | SemaType::U16 | SemaType::U32 | SemaType::U64
            | SemaType::Isize | SemaType::Usize => CastKind::Int,
            SemaType::Float | SemaType::Double | SemaType::F32 | SemaType::F64 => CastKind::Float,
            SemaType::Bool => CastKind::Bool,
            SemaType::Char => CastKind::Char,
            SemaType::Str => CastKind::Str,
            SemaType::Ptr(_) => CastKind::Pointer,
            SemaType::Named { def, .. } if handles.contains(self.ctx.symbols.lookup(*def).name.as_str()) => {
                CastKind::Pointer
            }
            SemaType::Null => CastKind::Null,
            SemaType::Var(_) | SemaType::Unknown => CastKind::Unknown,
            _ => CastKind::Other,
        }
    }

    /// A trait object widened to a supertrait of its trait (`dyn B` to `dyn A`
    /// for `trait B: A`), perhaps inside the same wrappers on both sides. It is
    /// the only way to write that conversion.
    fn is_upcast(&mut self, from: TypeId, to: TypeId) -> bool {
        if from == TypeId::ERROR || to == TypeId::ERROR {
            return false;
        }
        match (self.ctx.types.get(from).clone(), self.ctx.types.get(to).clone()) {
            (SemaType::Unique(a), SemaType::Unique(b))
            | (SemaType::Shared(a), SemaType::Shared(b))
            | (SemaType::SyncShared(a), SemaType::SyncShared(b))
            | (SemaType::Optional(a), SemaType::Optional(b)) => {
                let (a, b) = (self.behind_references(a), self.behind_references(b));
                self.is_upcast(a, b)
            }
            (SemaType::Dyn { trait_def, args }, SemaType::Dyn { trait_def: wanted, args: wanted_args }) => {
                let reached = self.supertrait_closure(&[BoundRef { trait_def, args }], from);
                reached.iter().any(|bound| {
                    bound.trait_def == wanted
                        && bound.args.len() == wanted_args.len()
                        && bound.args.iter().zip(&wanted_args).all(|(x, y)| self.same_type(*x, *y))
                })
            }
            _ => false,
        }
    }

    fn cast_is_legal(&mut self, from: TypeId, to: TypeId, byte_literal: bool, handles: &HashSet<&str>) -> bool {
        use CastKind::*;

        let from = self.behind_references(from);
        let to = self.behind_references(to);
        if from == to || self.same_type(from, to) || self.is_upcast(from, to) {
            return true;
        }
        let f = self.cast_kind(from, handles);
        let t = self.cast_kind(to, handles);
        // Any value has a text form.
        if t == Str || f == Unknown || t == Unknown {
            return true;
        }
        let optional = |ty: TypeId| match ty {
            TypeId::ERROR => None,
            _ => match self.ctx.types.get(ty) {
                SemaType::Optional(inner) => Some(*inner),
                _ => None,
            },
        };
        match (optional(from), optional(to)) {
            (Some(a), Some(b)) => return self.cast_is_legal(a, b, false, handles),
            (None, Some(b)) => return f == Null || self.cast_is_legal(from, b, byte_literal, handles),
            // Out of an optional: the cast stops the program on `null`.
            (Some(a), None) => return self.cast_is_legal(a, to, false, handles),
            (None, None) => {}
        }
        if f == Pointer || t == Pointer {
            let scalar = |k| matches!(k, Int | Byte | Float | Bool | Pointer);
            return scalar(f) && scalar(t);
        }
        match t {
            Int | Byte => matches!(f, Int | Byte | Float | Bool | Char | Str),
            Float => matches!(f, Int | Byte | Float),
            Char => matches!(f, Char | Byte) || byte_literal,
            _ => false,
        }
    }

    /// What to write instead, where there is a plain answer.
    fn cast_help(&self, from: TypeId, to: TypeId, handles: &HashSet<&str>) -> Option<&'static str> {
        use CastKind::*;

        let from = self.behind_references(from);
        let to = self.behind_references(to);
        let (f, t) = (self.cast_kind(from, handles), self.cast_kind(to, handles));
        let is_enum = from != TypeId::ERROR
            && matches!(self.ctx.types.get(from), SemaType::Named { def, .. }
                if matches!(self.ctx.symbols.lookup(*def).kind, DefKind::Enum));
        match (f, t) {
            (Int | Byte | Float, Bool) => Some("compare instead, for example `x != 0`"),
            (Str, Float) => Some("parse it with `to_float` or `to_double`"),
            (Bool, Float) => Some("go through an integer: `(b as int) as double`"),
            (Int, Char) => Some("only a `u8`, or a literal from 0 to 255, converts to `char`"),
            (Other, Int | Byte) if is_enum => Some("give each variant its number with `match`"),
            _ => None,
        }
    }
}
