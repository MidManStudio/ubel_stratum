// crates/core/src/error_management/errors/cfg/mod.rs
//! Diagnostics produced by `@cfg` / `@cfg_attr` evaluation and validation.
//! See docs/DIAGNOSTICS_RULES.md, "Error Code Registry", CFG-0xx.

use crate::error_management::render::Severity;
use crate::lexer::Span;

/// Every diagnostic raised while validating or evaluating `@cfg` / `@cfg_attr`
/// attributes or CLI cfg configuration flags.
#[derive(Debug, Clone)]
pub enum CfgError {
    /// Malformed or unsupported predicate form (wrong operator, arity, or value type).
    InvalidPredicate {
        message: String,
        suggestion: Option<String>,
        span: Span,
    },
    /// Unknown predicate in a reserved namespace (`target.*`, `build.*`) or unsupported built-in value.
    UnknownBuiltinPredicate {
        key: String,
        detail: String,
        suggestion: Option<String>,
        span: Span,
    },
    /// Undeclared custom cfg key, value, or feature (must be declared via `--check-cfg`).
    UndeclaredCustomCfg {
        detail: String,
        suggestion: Option<String>,
        span: Span,
    },
    /// Malformed `--check-cfg` or `--cfg` CLI specification.
    InvalidCheckCfgSpec {
        spec: String,
        reason: String,
        span: Span,
    },
    /// Non-host `--target TRIPLE` requested while only the host target catalog is supported.
    UnsupportedTarget {
        target: String,
        host: String,
        span: Span,
    },
    /// The entry file's `package`-line `@cfg` evaluated to false.
    EntryDisabled {
        span: Span,
    },
    /// Recursive `@cfg_attr` expansion exceeded the depth limit.
    CfgAttrRecursion {
        limit: usize,
        span: Span,
    },
    /// Warning: matching `target.triple` directly is brittle across toolchains and vendors.
    TargetTripleBrittle {
        span: Span,
    },
}

impl CfgError {
    pub fn span(&self) -> Span {
        match self {
            CfgError::InvalidPredicate { span, .. }
            | CfgError::UnknownBuiltinPredicate { span, .. }
            | CfgError::UndeclaredCustomCfg { span, .. }
            | CfgError::InvalidCheckCfgSpec { span, .. }
            | CfgError::UnsupportedTarget { span, .. }
            | CfgError::EntryDisabled { span }
            | CfgError::CfgAttrRecursion { span, .. }
            | CfgError::TargetTripleBrittle { span } => *span,
        }
    }

    pub fn message(&self) -> String {
        match self {
            CfgError::InvalidPredicate { message, .. } => message.clone(),
            CfgError::UnknownBuiltinPredicate { key, detail, .. } => {
                format!("unknown or unsupported cfg predicate `{key}`: {detail}")
            }
            CfgError::UndeclaredCustomCfg { detail, .. } => detail.clone(),
            CfgError::InvalidCheckCfgSpec { spec, reason, .. } => {
                format!("invalid cfg specification `{spec}`: {reason}")
            }
            CfgError::UnsupportedTarget { target, host, .. } => {
                format!("unsupported target `{target}` (only host target `{host}` is supported until cross-compilation lands)")
            }
            CfgError::EntryDisabled { .. } => {
                "entry file was disabled by its package-line `@cfg` attribute".to_string()
            }
            CfgError::CfgAttrRecursion { limit, .. } => {
                format!("`@cfg_attr` expansion exceeded maximum recursion depth ({limit})")
            }
            CfgError::TargetTripleBrittle { .. } => {
                "matching `target.triple` directly is brittle across vendors and toolchains".to_string()
            }
        }
    }

    pub fn suggestion(&self) -> Option<String> {
        match self {
            CfgError::InvalidPredicate { suggestion, .. } => suggestion.clone(),
            CfgError::UnknownBuiltinPredicate { suggestion, .. } => suggestion.clone(),
            CfgError::UndeclaredCustomCfg { suggestion, .. } => suggestion.clone(),
            CfgError::InvalidCheckCfgSpec { .. } => {
                Some("use `KEY`, `KEY=VAL1,VAL2`, `KEY=int`, or `feature=NAME1,NAME2`".to_string())
            }
            CfgError::UnsupportedTarget { host, .. } => {
                Some(format!("omit `--target` or pass `--target {host}`"))
            }
            CfgError::EntryDisabled { .. } => {
                Some("enable the predicate on the CLI or remove the package-line `@cfg` from the entry file".to_string())
            }
            CfgError::CfgAttrRecursion { .. } => {
                Some("simplify nested `cfg_attr(...)` expansions".to_string())
            }
            CfgError::TargetTripleBrittle { .. } => {
                Some("prefer structured keys such as `target.os`, `target.os.family`, `target.cpu.arch`, or `target.abi`".to_string())
            }
        }
    }

    pub fn is_warning(&self) -> bool {
        matches!(self, CfgError::TargetTripleBrittle { .. })
    }
}

impl std::fmt::Display for CfgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for CfgError {}

impl crate::error_management::render::Diagnosable for CfgError {
    // See docs/DIAGNOSTICS_RULES.md, "Error Code Registry", CFG-0xx.
    fn code(&self) -> &'static str {
        match self {
            CfgError::InvalidPredicate { .. } => "CFG-001",
            CfgError::UnknownBuiltinPredicate { .. } => "CFG-002",
            CfgError::UndeclaredCustomCfg { .. } => "CFG-003",
            CfgError::InvalidCheckCfgSpec { .. } => "CFG-004",
            CfgError::UnsupportedTarget { .. } => "CFG-005",
            CfgError::EntryDisabled { .. } => "CFG-006",
            CfgError::CfgAttrRecursion { .. } => "CFG-007",
            CfgError::TargetTripleBrittle { .. } => "CFG-008",
        }
    }

    fn span(&self) -> Span {
        self.span()
    }

    fn message(&self) -> String {
        self.message()
    }

    fn suggestion(&self) -> Option<String> {
        self.suggestion()
    }

    fn severity(&self) -> Severity {
        if self.is_warning() {
            Severity::Warning
        } else {
            Severity::Error
        }
    }
}
