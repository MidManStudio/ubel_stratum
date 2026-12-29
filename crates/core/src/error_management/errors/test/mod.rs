// src/error_management/errors/test/mod.rs
//! Errors produced by `sema/test_check.rs`, validating `@test` (and
//! `@test` + `@bench` mutual exclusion) attributes and signatures.
//! See docs/DIAGNOSTICS_RULES.md, "Error Code Registry", TEST-0xx.

use crate::lexer::Span;

/// Every diagnostic the `@test` attribute validation pass can raise.
#[derive(Debug, Clone)]
pub enum TestError {
    /// `@test` or `@bench` was placed on a declaration that is not a top-level function.
    InvalidTarget {
        attr: &'static str,
        item_kind: &'static str,
        span: Span,
    },
    /// Both `@test` and `@bench` were placed on the same function.
    ConflictingAttributes {
        fn_name: String,
        test_span: Span,
        bench_span: Span,
    },
    /// The same `@test` attribute appeared more than once on one function.
    DuplicateAttribute {
        fn_name: String,
        first_span: Span,
        dup_span: Span,
    },
    /// An argument inside `@test(...)` is not one of the supported modifiers.
    UnknownArg {
        arg: String,
        span: Span,
    },
    /// A `@test` function has parameters or an invalid return type.
    InvalidSignature {
        fn_name: String,
        reason: String,
        span: Span,
    },

    /// The same `@bench` attribute appeared more than once on one function.
    DuplicateBenchAttribute {
        fn_name: String,
        first_span: Span,
        dup_span: Span,
    },

    /// An argument inside `@bench(...)` is not one of the supported modifiers.
    UnknownBenchArg {
        arg: String,
        span: Span,
    },

    /// A `@bench` function has parameters, is async, or has an invalid return type.
    InvalidBenchSignature {
        fn_name: String,
        reason: String,
        span: Span,
    },
}

impl TestError {
    pub fn span(&self) -> Span {
        match self {
            TestError::InvalidTarget { span, .. } => *span,
            TestError::ConflictingAttributes { bench_span, .. } => *bench_span,
            TestError::DuplicateAttribute { dup_span, .. } => *dup_span,
            TestError::UnknownArg { span, .. } => *span,
            TestError::InvalidSignature { span, .. } => *span,
            TestError::DuplicateBenchAttribute { dup_span, .. } => *dup_span,
            TestError::UnknownBenchArg { span, .. } => *span,
            TestError::InvalidBenchSignature { span, .. } => *span,
        }
    }

    pub fn message(&self) -> String {
        match self {
            TestError::InvalidTarget { attr, item_kind, .. } => {
                format!("`@{attr}` can only be applied to a function, not a {item_kind}")
            }
            TestError::ConflictingAttributes { fn_name, .. } => {
                format!("function `{fn_name}` cannot have both `@test` and `@bench`")
            }
            TestError::DuplicateAttribute { fn_name, .. } => {
                format!("duplicate `@test` attribute on function `{fn_name}`")
            }
            TestError::UnknownArg { arg, .. } => {
                format!("unknown `@test` argument `{arg}`")
            }
            TestError::InvalidSignature { fn_name, reason, .. } => {
                format!("invalid `@test` signature on `{fn_name}`: {reason}")
            }
            TestError::DuplicateBenchAttribute { fn_name, .. } => {
                format!("duplicate `@bench` attribute on function `{fn_name}`")
            }
            TestError::UnknownBenchArg { arg, .. } => {
                format!("unknown `@bench` argument `{arg}`")
            }
            TestError::InvalidBenchSignature { fn_name, reason, .. } => {
                format!("invalid `@bench` signature on `{fn_name}`: {reason}")
            }
        }
    }

    pub fn suggestion(&self) -> Option<String> {
        match self {
            TestError::InvalidTarget { attr, .. } => {
                Some(format!("move `@{attr}` onto a top-level `fn` declaration"))
            }
            TestError::ConflictingAttributes { .. } => {
                Some("keep only `@test` for a correctness test or `@bench` for a benchmark".to_string())
            }
            TestError::DuplicateAttribute { .. } => {
                Some("combine modifiers into one attribute, e.g. `@test(ignore, should_panic)`".to_string())
            }
            TestError::UnknownArg { .. } => {
                Some("supported `@test` arguments are `ignore` and `should_panic`".to_string())
            }
            TestError::InvalidSignature { .. } => {
                Some("a `@test` function must take no parameters and return `void` (or `async` returning `Task<void>`)".to_string())
            }
            TestError::DuplicateBenchAttribute { .. } => {
                Some("combine modifiers into one attribute, e.g. `@bench(warmup = 5, iters = 50)`".to_string())
            }
            TestError::UnknownBenchArg { .. } => {
                Some("supported `@bench` arguments are `ignore`, `warmup = <>=0>`, and `iters = <>=1>`".to_string())
            }
            TestError::InvalidBenchSignature { .. } => {
                Some("a `@bench` function must be sync, take either 0 parameters or 1 `Bencher` parameter (`fn(b: Bencher)`), and return `void` (or omit the return type)".to_string())
            }
        }
    }
}

impl std::fmt::Display for TestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for TestError {}

impl crate::error_management::render::Diagnosable for TestError {
    // See docs/DIAGNOSTICS_RULES.md, "Error Code Registry", TEST-0xx.
    fn code(&self) -> &'static str {
        match self {
            TestError::InvalidTarget { .. }         => "TEST-001",
            TestError::ConflictingAttributes { .. } => "TEST-002",
            TestError::DuplicateAttribute { .. }    => "TEST-003",
            TestError::UnknownArg { .. }              => "TEST-004",
            TestError::InvalidSignature { .. }        => "TEST-005",
            TestError::DuplicateBenchAttribute { .. } => "TEST-006",
            TestError::UnknownBenchArg { .. }         => "TEST-007",
            TestError::InvalidBenchSignature { .. }   => "TEST-008",
        }
    }

    fn span(&self) -> Span { self.span() }
    fn message(&self) -> String { self.message() }
    fn suggestion(&self) -> Option<String> { self.suggestion() }

    fn secondary_spans(&self) -> Vec<(Span, String)> {
        match self {
            TestError::ConflictingAttributes { test_span, .. } => {
                vec![(*test_span, "`@test` written here".to_string())]
            }
            TestError::DuplicateAttribute { first_span, .. } => {
                vec![(*first_span, "first `@test` written here".to_string())]
            }
            TestError::DuplicateBenchAttribute { first_span, .. } => {
                vec![(*first_span, "first `@bench` written here".to_string())]
            }
            _ => Vec::new(),
        }
    }
}
