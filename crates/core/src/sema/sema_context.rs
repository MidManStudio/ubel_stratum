// src/sema/sema_context.rs
//! `SemaContext` — the accumulated output of all semantic analysis passes.
//!
//! Instead of modifying the (immutable, arena-allocated) AST, every pass
//! records its discoveries in side tables stored here.
//! The interpreter and later the LLVM backend receive both the original `Program`
//! and a `SemaContext` and use them together.
//!
//! # Side table layout
//!
//! | Table              | Key        | Value              | Filled by        |
//! |--------------------|------------|--------------------|------------------|
//! | `resolutions`      | use `Span` | `DefId`            | name_resolution  |
//! | `top_level`        | name       | `DefId`            | name_resolution  |
//! | `def_types`        | `DefId`    | `TypeId`           | type_infer       |
//! | `expr_types`       | `Span`     | `TypeId`           | type_infer       |
//! | `binding_types`    | `Span`     | `TypeId`           | type_infer       |
//! | `int_literal_types`| `Span`     | `IntSuffix`        | type_infer       |
//! | `trait_call_sites` | `Span`     | `String` (trait)   | type_infer       |
//! | `symbols`          | —          | `SymbolTable`      | name_resolution  |
//! | `types`            | —          | `TypeTable`        | type_infer       |

#![allow(dead_code)]

use std::collections::HashMap;
use crate::ast::common::{Span, TierAnnotation};
use crate::lexer::token::IntSuffix;
use crate::sema::symbol_table::{DefId, ResolutionMap, SymbolTable};
use crate::sema::type_table::{TypeId, TypeTable};

/// Metadata recorded for each valid top-level `@test` function by `sema::test_check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestFnMeta {
    pub name:         String,
    pub span:         Span,
    pub attr_span:    Span,
    pub is_async:     bool,
    pub ignore:       bool,
    pub should_panic: bool,
}

/// Metadata recorded for each valid top-level `@bench` function by `sema::test_check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchFnMeta {
    pub name:        String,
    pub span:        Span,
    pub attr_span:   Span,
    pub ignore:      bool,
    pub warmup:      Option<usize>,
    pub iters:       Option<usize>,
    pub has_bencher: bool,
}

/// Marks that `type_infer/unique_refs.rs` leaves in `trait_call_sites` for the interpreter (D32, S4c). They are not
/// trait names; the interpreter looks every method call up there anyway.
pub const OPTIONAL_TAKE: &str = "?optional-take";
pub const REFERENCE_GET: &str = "?reference-get";

/// The complete output of semantic analysis for one compilation unit.
///
/// Pass this alongside `Program<'ast>` to any downstream consumer.
#[derive(Debug, Default)]
pub struct SemaContext {
    /// Symbol table: all definitions in the program.
    pub symbols: SymbolTable,

    /// Resolution map: every identifier use → the definition it refers to.
    pub resolutions: ResolutionMap,

    /// Type table: all types encountered / inferred.
    pub types: TypeTable,

    /// Inferred type for every expression node, keyed by the expression's `Span`.
    pub expr_types: HashMap<Span, TypeId>,

    /// Inferred type for every let-binding / parameter, keyed by the binding's `Span`.
    pub binding_types: HashMap<Span, TypeId>,

    /// The width an unsuffixed integer literal ended up with, keyed by the
    /// literal's own `Span`. Only literals whose context picked a type the
    /// runtime represents differently from the default 64-bit `int`
    /// (`u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`, `usize`) get an
    /// entry; a literal with no entry is a plain `int`. The interpreter
    /// has no static types of its own, so this table is how it learns
    /// that `5` in `let x: u8 = 5` is a `u8` (docs/PARKED_IDEAS.md,
    /// "Unsuffixed integer literals").
    pub int_literal_types: HashMap<Span, IntSuffix>,

    /// Method calls that sema resolved THROUGH A TRAIT (a call on a type
    /// parameter bounded by a trait, or on the abstract `Self` inside a
    /// trait's default method), keyed by the callee's `Span`, with the
    /// trait's name. Through a bound only the trait's methods are visible,
    /// so the call must run the trait's method even when the concrete type
    /// also has an inherent method of the same name. The interpreter looks
    /// the concrete type up in its per-trait table for these calls instead
    /// of the flat table where an inherent method wins.
    pub trait_call_sites: HashMap<Span, String>,

    /// A builtin renamed by an import (`summon std.collections.List as L`):
    /// the local name to the builtin's own name (`"L"` to `"List"`). Name
    /// resolution fills it from the validated imports. type_infer reads it
    /// where a name written in a type (`L<int>`) has to become the builtin
    /// type, because a type position records no resolution of its own.
    pub builtin_aliases: HashMap<String, String>,

    /// The tier of a method of an `impl Trait for Type` that writes no tier
    /// of its own (nor does its `impl`, nor a tier block around it): it takes
    /// the tier the trait declares, which the parser cannot know. Keyed by the
    /// method's `Span`. A method with no entry keeps `MethodDecl::tier`.
    /// type_infer fills it before any body is inferred; both it and the tier
    /// pass read it through `method_tier`.
    pub method_tiers: HashMap<Span, TierAnnotation>,

    /// Module-level (top-level item) name -> DefId, populated during
    /// name resolution's pre-declare step. Used by type_infer to resolve
    /// type positions (`: Foo`, `Foo<T>`, struct-literal paths) without
    /// re-walking scopes.
    pub top_level: HashMap<String, DefId>,

    /// The resolved type of a *definition* (function signature, field,
    /// struct/enum-as-type, local binding, parameter), keyed by DefId.
    /// Every identifier use-site already knows its DefId via `resolutions`,
    /// so this is the one lookup type_infer needs to get an Ident's type.
    pub def_types: HashMap<DefId, TypeId>,

    /// Valid top-level `@test` functions discovered by `sema::test_check`, in
    /// source declaration order.
    pub test_fns: Vec<TestFnMeta>,

    /// Valid top-level `@bench` functions discovered by `sema::test_check`, in
    /// source declaration order.
    pub bench_fns: Vec<BenchFnMeta>,

    /// The type of each expression node, by its address. `expr_types` is keyed by span, and the segments of a dotted
    /// path (`h`, `h.data`) share one, so there the outer type overwrites the inner (S4a).
    pub node_types: HashMap<usize, TypeId>,
    /// The keys of `node_types` in the order they were first recorded.
    pub node_order: Vec<usize>,
}

impl SemaContext {
    pub fn new() -> Self { SemaContext::default() }

    // ── Resolution helpers ─────────────────────────────────────────

    pub fn resolution(&self, span: Span) -> Option<DefId> {
        self.resolutions.get(span)
    }

    pub fn def_at(&self, span: Span) -> Option<&crate::sema::symbol_table::Def> {
        self.resolutions.get(span).map(|id| self.symbols.lookup(id))
    }

    /// The tier a method body is checked at: the one resolved from its trait
    /// when it takes the trait's tier (`method_tiers`), otherwise the tier the
    /// parser put on the method.
    pub fn method_tier(&self, m: &crate::ast::declarations::MethodDecl<'_>) -> TierAnnotation {
        self.method_tiers.get(&m.span).copied().unwrap_or(m.tier)
    }

    pub fn top_level_def(&self, name: &str) -> Option<DefId> {
        self.top_level.get(name).copied()
    }

    // ── Type helpers ───────────────────────────────────────────────

    pub fn expr_type(&self, span: Span) -> Option<TypeId> {
        self.expr_types.get(&span).copied()
    }

    pub fn set_expr_type(&mut self, span: Span, ty: TypeId) {
        self.expr_types.insert(span, ty);
    }

    pub fn node_type(&self, e: &crate::ast::expressions::Expr<'_>) -> Option<TypeId> {
        self.node_types.get(&(e as *const _ as usize)).copied()
    }

    pub fn set_node_type(&mut self, e: &crate::ast::expressions::Expr<'_>, ty: TypeId) {
        let key = e as *const _ as usize;
        if self.node_types.insert(key, ty).is_none() {
            self.node_order.push(key);
        }
    }

    pub fn set_binding_type(&mut self, span: Span, ty: TypeId) {
        self.binding_types.insert(span, ty);
    }

    pub fn binding_type(&self, span: Span) -> Option<TypeId> {
        self.binding_types.get(&span).copied()
    }

    /// The resolved type of a definition. `None` until type_infer visits it.
    pub fn def_type(&self, id: DefId) -> Option<TypeId> {
        self.def_types.get(&id).copied()
    }

    pub fn set_def_type(&mut self, id: DefId, ty: TypeId) {
        self.def_types.insert(id, ty);
    }
    }
