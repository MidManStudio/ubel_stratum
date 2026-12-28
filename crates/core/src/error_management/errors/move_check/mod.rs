// src/error_management/errors/move_check/mod.rs
//! Errors produced by the move/ownership fixed point (see
//! `crates/core/src/sema/move_paths.rs`) — the reachability combination
//! of its reads, moves and writes of places into real diagnostics.
//! New family, not a split-out of an existing one, same call `borrow`
//! made for the loan half (see that family's own module doc) — moving
//! and aliasing are genuinely different questions about a value even
//! though both live under LOW-tier's umbrella.

use crate::lexer::Span;

/// Every error the LOW-tier move checker can raise.
#[derive(Debug, Clone)]
pub enum MoveError {
    /// A `Unique<T>`-typed local was used again after an earlier bare
    /// (non-`&`/`&mut`) use had already consumed it, on some path that
    /// reaches this one with no redefinition in between. May-analysis,
    /// same philosophy `borrow_check.rs`'s own `ConflictingAccessWhileBorrowed`
    /// uses for loans: a value that *might* already be moved on some
    /// path is rejected unconditionally, matching real move semantics —
    /// not just when it's moved on literally every path. See
    /// `move_paths.rs` for how this is
    /// computed, including the loop-back-edge case where a value moved
    /// on one iteration is used again on the next.
    UseAfterMove {
        /// The local that was moved (e.g. `a` in `let b = a`).
        place: String,
        /// Where the earlier, consuming use happened.
        moved_span: Span,
        /// Where the later, invalid use happens.
        used_span: Span,
    },
    /// A struct marked `@copy` has a field whose type is not Copy (D32.2, `sema/copy_check.rs`). `@copy` makes the
    /// struct copy instead of move, which is only sound when every field is Copy, as in Rust.
    CopyFieldNotCopy {
        struct_name: String,
        field:       String,
        /// Why the field's type is not Copy, in words.
        reason:      String,
        field_span:  Span,
    },
    /// A struct value (not a `@copy` struct) was used after it moved (D32.2, S2b). Same MOVE-001, a different hint
    /// than for a `Unique`: the way out is a borrow, `@copy`, or a fresh value.
    StructUseAfterMove {
        place:      String,
        moved_span: Span,
        used_span:  Span,
    },
    /// `place` was used as a whole after `part`, somewhere under it, was moved out (S4a). Same MOVE-001.
    PartlyMoved {
        place:      String,
        part:       String,
        moved_span: Span,
        used_span:  Span,
    },
    /// A move-only value was taken by value through a reference, or out of an element (S4a).
    NotOwned {
        place:   String,
        element: bool,
        span:    Span,
    },
}

impl MoveError {
    pub fn span(&self) -> Span {
        match self {
            MoveError::UseAfterMove { used_span, .. } => *used_span,
            MoveError::CopyFieldNotCopy { field_span, .. } => *field_span,
            MoveError::PartlyMoved { used_span, .. } => *used_span,
            MoveError::NotOwned { span, .. } => *span,
            MoveError::StructUseAfterMove { used_span, .. } => *used_span,
        }
    }

    pub fn message(&self) -> String {
        match self {
            MoveError::UseAfterMove { place, .. } =>
                format!("use of `{}` after it was already moved", place),
            MoveError::CopyFieldNotCopy { struct_name, field, reason, .. } =>
                format!("`@copy` struct `{}` has field `{}` that is not Copy: {}", struct_name, field, reason),
            MoveError::PartlyMoved { place, part, .. } =>
                format!("use of `{}` after `{}` was moved out of it", place, part),
            MoveError::NotOwned { place, element, .. } =>
                format!("cannot move `{}` out of {}", place, if *element { "an element" } else { "a reference" }),
            MoveError::StructUseAfterMove { place, .. } =>
                format!("use of `{}` after it was already moved", place),
        }
    }

    pub fn suggestion(&self) -> Option<String> {
        match self {
            MoveError::UseAfterMove { place, .. } =>
                Some(format!(
                    "`{}` is `Unique<T>` -- move-only, not `Copy`. Borrow it instead \
                     (`&{}`/`&mut {}`) if the earlier use didn't need to consume it, \
                     or reassign a fresh value to `{}` before this point",
                     place, place, place, place
                )),
            MoveError::CopyFieldNotCopy { struct_name, .. } =>
                Some(format!(
                    "a `@copy` struct may only hold Copy fields, as in Rust: numbers, `bool`, `char`, shared \
                     references (`&T`), `Ptr<T>` and other `@copy` structs. Remove `@copy` from `{}` (it then \
                     moves instead of copying) or change the field's type",
                    struct_name
                )),
            MoveError::PartlyMoved { place, part, .. } =>
                Some(format!(
                    "the other fields of `{}` can still be used on their own. Assign a new value to `{}` before using \
                     `{}` as a whole, or borrow `{}` instead of moving it",
                    place, part, place, part
                )),
            MoveError::NotOwned { place, .. } =>
                Some(format!("`{}` is move-only and belongs to someone else here. Borrow it instead (`&{}`)", place, place)),
            MoveError::StructUseAfterMove { place, .. } =>
                Some(format!(
                    "`{}` is a struct value, and a struct moves instead of copying unless it is marked `@copy`. Borrow it \
                     (`&{}` / `&mut {}`) if the earlier use did not need to consume it, mark the struct `@copy` if it is \
                     plain data (numbers, `bool`, `char`, shared references, other `@copy` structs), or assign a fresh \
                     value to `{}` before this point",
                    place, place, place, place
                )),
        }
    }
}

impl std::fmt::Display for MoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for MoveError {}

impl crate::error_management::render::Diagnosable for MoveError {
    // See docs/DIAGNOSTICS_RULES.md, "Error Code Registry" — MOVE-0xx.
    fn code(&self) -> &'static str {
        match self {
            MoveError::UseAfterMove { .. } => "MOVE-001",
            MoveError::CopyFieldNotCopy { .. } => "MOVE-002",
            MoveError::PartlyMoved { .. } => "MOVE-001",
            MoveError::NotOwned { .. } => "MOVE-003",
            MoveError::StructUseAfterMove { .. } => "MOVE-001",
        }
    }
    fn span(&self) -> Span { self.span() }
    fn message(&self) -> String { self.message() }
    fn suggestion(&self) -> Option<String> { self.suggestion() }

    fn secondary_spans(&self) -> Vec<(Span, String)> {
        match self {
            MoveError::UseAfterMove { moved_span, .. } =>
                vec![(*moved_span, "value moved here".to_string())],
            MoveError::CopyFieldNotCopy { .. } => Vec::new(),
            MoveError::PartlyMoved { moved_span, part, .. } =>
                vec![(*moved_span, format!("`{}` moved here", part))],
            MoveError::NotOwned { .. } => Vec::new(),
            MoveError::StructUseAfterMove { moved_span, .. } =>
                vec![(*moved_span, "value moved here".to_string())],
        }
    }
}
