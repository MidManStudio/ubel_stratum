// src/sema/mod.rs
//! Semantic analysis, six passes over the arena AST.
//!
//! Pass order:
//!   1. name_resolution  → SymbolTable, ResolutionMap, top_level map
//!   2. lifetime_check   → well-formedness of `[lifetime L]`/`[lifetime
//!      L where L outlives M]` declarations on functions and structs,
//!      and of the lifetime names their own signatures/fields use.
//!      Purely structural, no CFG or type information needed, which is
//!      why it runs this early rather than alongside borrow_check. Does
//!      NOT check that real usage respects a declared outlives bound,
//!      that fixed point is still borrow_check's unbuilt job (see
//!      lifetime_check.rs's own module doc)
//!   3. type_infer       → TypeTable, expr_types, def_types, arena coloring
//!   4. tier_check       → enforces HIGH/MID/LOW cross-tier rules
//!   5. borrow_check     → LOW-tier liveness-gated borrow checking
//!      (Phase D: cfg.rs builds the graph, facts.rs collects loan/kill/
//!      invalidation facts over it, borrow_check.rs runs the actual
//!      liveness/reaching fixed point and turns real violations into
//!      diagnostics; see borrow_check.rs's module doc for exactly what
//!      this pass does and doesn't catch yet)
//!   6. move_paths       → LOW-tier move checking by place
//!      (a local, or a field path under it), by Rust's rules, partial
//!      moves included (move_paths.rs, over the same cfg.rs graph)
//!   7. outlives_check   → Phase E2 + E4 (`docs/OUTLIVES_RULES.md`):
//!      function-call boundary only, single declared lifetime per
//!      callee signature — the `edge struct` construction boundary and
//!      multi-lifetime `outlives` propagation are later slices, not
//!      built yet. Reuses Phase E1's `borrow_check::compute_loan_regions`
//!      directly; see outlives_check.rs's own module doc for exactly
//!      what counts as a violation in the no-propagation-yet case.
//!
//! Each pass appends errors to a shared ErrorManager and the orchestrator
//! stops after any phase that produced errors.

pub mod symbol_table;
pub mod sema_context;
pub mod type_table;
pub mod name_resolution;
mod type_names;
pub mod lifetime_check;
pub mod type_infer;
pub mod tier_check;
pub mod borrow_check;
pub mod move_paths;
pub mod copy_check;
pub mod outlives_check;
pub mod test_check;

#[cfg(test)]
mod tests;
mod cfg;
mod facts;

pub use symbol_table::{DefId, DefKind, Def, SymbolTable, ResolutionMap, Scope, ScopeStack};
pub use sema_context::SemaContext;
pub use type_table::{TypeId, TypeTable, SemaType, ArenaId};

use crate::ast::arena::AstArena;
use crate::ast::root::Program;
use crate::error_management::{ErrorManager, errors::{BorrowError, MoveError, LifetimeError}};

/// Run all semantic analysis passes on `program`.
/// Returns a populated `SemaContext` on success, `Err(ErrorManager)` on failure.
pub fn analyse<'ast>(
    program: &Program<'ast>,
    _arena:  &'ast AstArena,
    source:  String,
) -> Result<SemaContext, ErrorManager> {
    let mut errors = ErrorManager::new(source);
    let mut ctx    = SemaContext::new();

    // ── Pass 1: Name resolution ──────────────────────────────────
    name_resolution::resolve(program, &mut ctx, &mut errors);
    // Every written type names something; inference would accept any that does not.
    type_names::check(program, &mut errors);
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 2: Lifetime declaration well-formedness ─────────────
    lifetime_check::check(program, &mut errors);
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 3: Type inference + arena coloring ───────────────────
    type_infer::infer(program, &mut ctx, &mut errors);
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 4: Tier rule enforcement ─────────────────────────────
    tier_check::check(program, &ctx, &mut errors);
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 5: LOW-tier borrow checking (Phase D) ────────────────
    for violation in borrow_check::check_program(program) {
        errors.add_borrow_error(BorrowError::ConflictingAccessWhileBorrowed {
            place: violation.place,
            loan_span: violation.loan_span,
            conflict_span: violation.conflict_span,
        });
    }
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 6: LOW-tier move checking ────────────────────────────
    for violation in move_paths::check_program(program, &ctx) {
        errors.add_move_error(match violation {
            move_paths::Violation::Moved { place, moved_span, used_span, is_struct: true } => {
                MoveError::StructUseAfterMove { place, moved_span, used_span }
            }
            move_paths::Violation::Moved { place, moved_span, used_span, .. } => {
                MoveError::UseAfterMove { place, moved_span, used_span }
            }
            move_paths::Violation::PartlyMoved { place, part, moved_span, used_span } => {
                MoveError::PartlyMoved { place, part, moved_span, used_span }
            }
            move_paths::Violation::NotOwned { place, element, span } => MoveError::NotOwned { place, element, span },
        });
    }

    // -- Pass 6b: a `@copy` struct may hold only Copy fields (D32.2, S2a) --
    for violation in copy_check::check_program(program) {
        errors.add_move_error(MoveError::CopyFieldNotCopy {
            struct_name: violation.struct_name,
            field:       violation.field,
            reason:      violation.reason,
            field_span:  violation.field_span,
        });
    }
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 7: Outlives boundary checking (Phase E2 + E3 + E4) ────
    for violation in outlives_check::check_program(program) {
        match violation {
            outlives_check::Violation::BoundaryTooShort { lifetime, loan_span, call_span } => {
                errors.add_lifetime_error(LifetimeError::BoundaryTooShort {
                    lifetime, loan_span, call_span,
                });
            }
            outlives_check::Violation::NonLocalBoundaryValue { lifetime, call_span } => {
                errors.add_lifetime_error(LifetimeError::NonLocalBoundaryValue {
                    lifetime, call_span,
                });
            }
            outlives_check::Violation::OutlivesConstraintViolated {
                longer, shorter, longer_span, shorter_span, constraint_span,
            } => {
                errors.add_lifetime_error(LifetimeError::OutlivesConstraintViolated {
                    longer, shorter, longer_span, shorter_span, constraint_span,
                });
            }
        }
    }
    if errors.has_errors() {
        return Err(errors);
    }

    // ── Pass 8: `@test` discovery & validation (TB1) ───────────────
    test_check::check(program, &mut ctx, &mut errors);
    if errors.has_errors() {
        return Err(errors);
    }

    Ok(ctx)
}
