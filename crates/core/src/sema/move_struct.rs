//! Which locals of a LOW function are move-only values, found from inferred types: struct values (D32.2, slice S2b) and
//! `Unique<T>` values (D32.3, slice S3a; provisional, docs/LOW_DESIGN.md).
//!
//! A struct moves by default and copies only when it is declared `@copy` (S2a checks that declaration). The move
//! checker (`move_check`) is purely syntactic and has always recognised a move-only local by its look: an annotation
//! `Unique<..>` or a direct `Unique.new(..)`. A struct value cannot be recognised like that: it arrives from a struct
//! literal, from a call, from a parameter, from an `if`. So this module asks sema, which has already inferred every
//! type (`SemaContext::binding_types`, keyed by the `let` statement or the parameter), and hands the move checker a
//! plain set of names to track.
//!
//! A local is move-only when its inferred type is a struct that is not `@copy`:
//!
//! * a `let` whose binding has the type of such a struct (a literal, a call result, an `if`, anything);
//! * a by-value parameter of such a type (a `&T` parameter has a reference type and is never tracked).
//!
//! Like the `Unique` tracking this is by name: a name is only tracked if every binding of that name in the function
//! (every `let`, every parameter) has such a type, so a name that is shadowed by something else is left alone rather
//! than risk a wrong report. A name that a pattern, a loop variable or a closure parameter also binds is not seen
//! here, the same narrow gap the `Unique` tracking has. Under-approximation, never a rejected safe program.
//!
//! S3a does the same for `Unique<T>`. The syntactic rule in `move_facts` sees only a `let` annotated `Unique<..>` or
//! initialised by `Unique.new(..)`; it never saw a by-value parameter or a value that comes back from a call. Those are
//! recognised here by their inferred type (`SemaType::Unique`) and handed over as a second set. A name is tracked as one
//! kind only if every binding of it in the function is that kind; a name bound as both, or as anything else, is left alone.

use std::collections::HashSet;

use crate::ast::common::TierAnnotation;
use crate::ast::declarations::{FunctionDecl, ParamKind};
use crate::ast::root::{Item, Program};
use crate::ast::statements::{BindingTarget, StmtKind};
use crate::sema::cfg::Cfg;
use crate::sema::sema_context::SemaContext;
use crate::sema::symbol_table::DefKind;
use crate::sema::type_table::{SemaType, TypeId};

/// The names of the structs that copy: those marked `@copy` (the attribute `copy_check` validates), and the extern
/// types, which are plain handle values in every tier (D21, D31) and so are never moved.
pub fn copy_struct_names<'ast>(program: &Program<'ast>) -> HashSet<&'ast str> {
    let mut names = HashSet::new();
    for item in program.items {
        if let Item::Struct(s) = item {
            if s.attributes.iter().any(|a| a.name == "copy" || a.name == "extern") {
                names.insert(s.name);
            }
        }
    }
    names
}

/// Is this type a struct value that moves (a struct that is not `@copy`)?
fn is_move_only_struct(ctx: &SemaContext, ty: TypeId, copy_structs: &HashSet<&str>) -> bool {
    match ctx.types.get(ty) {
        SemaType::Named { def, .. } => {
            let d = ctx.symbols.lookup(*def);
            matches!(d.kind, DefKind::Struct { .. }) && !copy_structs.contains(d.name.as_str())
        }
        _ => false,
    }
}

/// What one binding is, for tracking: a move-only struct, a `Unique<T>`, or neither.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Struct,
    Unique,
    Other,
}

fn kind_of(ctx: &SemaContext, ty: Option<TypeId>, copy_structs: &HashSet<&str>) -> Kind {
    match ty {
        Some(ty) if is_move_only_struct(ctx, ty, copy_structs) => Kind::Struct,
        Some(ty) if matches!(ctx.types.get(ty), SemaType::Unique(_)) => Kind::Unique,
        _ => Kind::Other,
    }
}

/// The names of the locals and parameters of one function that the move checker tracks because of their inferred type.
#[derive(Debug, Default)]
pub struct MoveOnly<'ast> {
    /// Locals and by-value parameters that are move-only struct values.
    pub structs: HashSet<&'ast str>,
    /// Locals and by-value parameters of type `Unique<T>`: a parameter, a call result, anything the syntactic rule misses.
    pub uniques: HashSet<&'ast str>,
}

/// The names of the locals and parameters of this function that are move-only struct values or `Unique<T>` values.
pub fn move_only_locals<'ast>(
    f:            &'ast FunctionDecl<'ast>,
    graph:        &Cfg<'ast>,
    ctx:          &SemaContext,
    copy_structs: &HashSet<&str>,
) -> MoveOnly<'ast> {
    let mut bindings: Vec<(&'ast str, Kind)> = Vec::new();

    for p in f.params {
        if let ParamKind::Named { name, .. } = p.kind {
            bindings.push((name, kind_of(ctx, ctx.binding_type(p.span), copy_structs)));
        }
    }

    for block in &graph.blocks {
        for stmt in &block.stmts {
            if let StmtKind::Let { binding: BindingTarget::Ident(name), value, .. } = &stmt.kind {
                let ty = ctx.binding_type(stmt.span).or_else(|| ctx.expr_type(value.span));
                bindings.push((*name, kind_of(ctx, ty, copy_structs)));
            }
        }
    }

    // A name is tracked as one kind only when every binding of it has that kind.
    let mut tracked = MoveOnly::default();
    for (name, kind) in &bindings {
        let all = |k: Kind| bindings.iter().filter(|(n, _)| n == name).all(|(_, b)| *b == k);
        match kind {
            Kind::Struct if all(Kind::Struct) => {
                tracked.structs.insert(*name);
            }
            Kind::Unique if all(Kind::Unique) => {
                tracked.uniques.insert(*name);
            }
            _ => {}
        }
    }
    tracked
}

/// Only the free LOW functions are move-checked (the same scope as the `Unique` tracking).
pub fn is_checked_function(f: &FunctionDecl<'_>) -> bool {
    f.tier == TierAnnotation::Low
}
