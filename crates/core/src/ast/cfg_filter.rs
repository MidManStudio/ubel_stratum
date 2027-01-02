// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/CFG_DESIGN.md, section "Evaluation and filtering"
// ============================================================================
// crates/core/src/ast/cfg_filter.rs
//! Full `@cfg` / `@cfg_attr` validation, evaluation, expansion, and AST filtering.
//!
//! Runs after parsing (so syntax errors inside disabled code are still
//! reported) and before module loading, linking, and semantic analysis.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::arena::AstArena;
use crate::ast::common::{AttrArg, AttrOp, AttrValue, Attribute, Span, TierAnnotation};
use crate::ast::declarations::{
    EnumVariant, EnumVariantPayload, FieldDecl, MethodDecl, StructMember, TraitItem,
};
use crate::ast::root::{Import, Item, Program};
use crate::error_management::errors::CfgError;

/// Maximum depth for nested `@cfg_attr(..., cfg_attr(...))` expansion.
pub const MAX_CFG_ATTR_DEPTH: usize = 32;

/// Resolved target facts for `target.*` predicates.
///
/// Only the host OS and architecture are supported until LLVM cross-compilation
/// lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInfo {
    pub os: String,
    pub os_family: String,
    pub os_version: Option<String>,
    pub os_api_level: Option<i64>,
    pub cpu_arch: String,
    pub cpu_model: String,
    pub cpu_features: BTreeSet<String>,
    pub pointer_width: i64,
    pub endian: &'static str,
    pub atomics: BTreeSet<String>,
    pub atomic_aligned: BTreeSet<String>,
    pub abi: String,
    pub abi_variant: Option<String>,
    pub vendor: String,
    pub object_format: String,
    pub triple: String,
}

impl TargetInfo {
    /// Detect target facts for the current host machine.
    pub fn host() -> Self {
        let os = std::env::consts::OS.to_string();
        let os_family = if cfg!(target_family = "wasm") || os == "wasm" {
            "wasm".to_string()
        } else {
            std::env::consts::FAMILY.to_string()
        };
        let cpu_arch = std::env::consts::ARCH.to_string();
        let cpu_model = default_cpu_model(&cpu_arch).to_string();
        let pointer_width = if cfg!(target_pointer_width = "64") {
            64
        } else if cfg!(target_pointer_width = "32") {
            32
        } else {
            16
        };
        let endian = if cfg!(target_endian = "little") {
            "little"
        } else {
            "big"
        };
        let mut atomics = BTreeSet::new();
        for w in ["8", "16", "ptr"] {
            atomics.insert(w.to_string());
        }
        if pointer_width >= 32 {
            atomics.insert("32".to_string());
        }
        if pointer_width >= 64 {
            atomics.insert("64".to_string());
        }
        let atomic_aligned = atomics.clone();

        let abi = if cfg!(target_env = "gnu") {
            "gnu"
        } else if cfg!(target_env = "musl") {
            "musl"
        } else if cfg!(target_env = "msvc") {
            "msvc"
        } else if cfg!(target_env = "sgx") {
            "sgx"
        } else {
            ""
        }
        .to_string();

        let vendor = if cfg!(any(target_os = "macos", target_os = "ios")) {
            "apple"
        } else if cfg!(target_os = "windows") {
            "pc"
        } else {
            "unknown"
        }
        .to_string();

        let object_format = if cfg!(target_os = "windows") {
            "coff"
        } else if cfg!(any(target_os = "macos", target_os = "ios")) {
            "macho"
        } else if cfg!(target_family = "wasm") {
            "wasm"
        } else {
            "elf"
        }
        .to_string();

        let triple_os = if os == "macos" { "darwin" } else { os.as_str() };
        let triple = if abi.is_empty() {
            format!("{cpu_arch}-{vendor}-{triple_os}")
        } else {
            format!("{cpu_arch}-{vendor}-{triple_os}-{abi}")
        };

        TargetInfo {
            os,
            os_family,
            os_version: None,
            os_api_level: None,
            cpu_arch,
            cpu_model,
            cpu_features: BTreeSet::new(),
            pointer_width,
            endian,
            atomics,
            atomic_aligned,
            abi,
            abi_variant: None,
            vendor,
            object_format,
            triple,
        }
    }

    /// Validate a `--target TRIPLE` argument against the host-only catalog.
    pub fn from_host_triple(requested: &str) -> Result<Self, CfgError> {
        let host = Self::host();
        let trimmed = requested.trim();
        let darwin_alias = host.os == "macos"
            && trimmed == format!("{}-{}-macos", host.cpu_arch, host.vendor);
        if trimmed == host.triple || darwin_alias {
            return Ok(host);
        }
        Err(CfgError::UnsupportedTarget {
            target: trimmed.to_string(),
            host: host.triple,
            span: zero_span(),
        })
    }

    /// Apply `--cpu MODEL` selection. `baseline` maps to the host portable
    /// default model; `native` uses a non-selector label; any other non-empty
    /// string is stored directly as the resolved model.
    pub fn with_cpu_selection(mut self, model: &str) -> Result<Self, CfgError> {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: format!("--cpu {model}"),
                reason: "CPU model name cannot be empty".to_string(),
                span: zero_span(),
            });
        }
        self.cpu_model = match trimmed {
            "baseline" => default_cpu_model(&self.cpu_arch).to_string(),
            "native" => format!("{}-native", self.cpu_arch),
            other => other.to_string(),
        };
        Ok(self)
    }
}

fn default_cpu_model(arch: &str) -> &str {
    match arch {
        "x86_64" => "x86-64",
        "x86" => "i686",
        "aarch64" => "generic",
        _ => "generic",
    }
}

/// Allowed shape of a declared custom cfg key from `--check-cfg`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredKey {
    /// Bare boolean flag: `--check-cfg my_flag`.
    Bool,
    /// String key with declared allowed values: `--check-cfg render=vulkan,gl`.
    Strings(BTreeSet<String>),
    /// Integer key with declared allowed values: `--check-cfg tier=1,2,3`.
    Ints(BTreeSet<i64>),
    /// Open integer key allowing ordered comparisons: `--check-cfg level=int`.
    AnyInt,
}

/// Declared custom cfg keys and features populated by `--check-cfg`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckCfgSchema {
    pub features: BTreeSet<String>,
    pub keys: BTreeMap<String, DeclaredKey>,
}

impl CheckCfgSchema {
    /// Parse and register one `--check-cfg SPEC` argument.
    ///
    /// Supported forms:
    /// - `KEY` (bare boolean custom key)
    /// - `feature.NAME` (declares feature `NAME`)
    /// - `feature=NAME1,NAME2` (declares features `NAME1`, `NAME2`)
    /// - `KEY=int` (open integer custom key supporting `<`, `<=`, `>`, `>=`)
    /// - `KEY=V1,V2,...` (integer set if every value parses as `i64`, else string set)
    pub fn add_spec(&mut self, spec: &str) -> Result<(), CfgError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: spec.to_string(),
                reason: "specification cannot be empty".to_string(),
                span: zero_span(),
            });
        }
        if let Some((raw_key, raw_vals)) = trimmed.split_once('=') {
            let key = raw_key.trim();
            validate_custom_key_name(spec, key)?;
            let vals: Vec<&str> = raw_vals
                .split(',')
                .map(|v| strip_optional_quotes(v.trim()))
                .filter(|v| !v.is_empty())
                .collect();
            if vals.is_empty() {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: "missing allowed value(s) after `=`".to_string(),
                    span: zero_span(),
                });
            }
            if key == "feature" {
                for v in vals {
                    if !is_valid_cfg_ident(v) {
                        return Err(CfgError::InvalidCheckCfgSpec {
                            spec: spec.to_string(),
                            reason: format!("invalid feature name `{v}`"),
                            span: zero_span(),
                        });
                    }
                    self.features.insert(v.to_string());
                }
                return Ok(());
            }
            if key.starts_with("feature.") {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: "declare features with `feature=a,b` or `feature.a`".to_string(),
                    span: zero_span(),
                });
            }
            if is_reserved_namespace(key) {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: format!("`{key}` is in a reserved built-in namespace"),
                    span: zero_span(),
                });
            }
            if vals.len() == 1 && vals[0] == "int" {
                match self.keys.get(key) {
                    None | Some(DeclaredKey::AnyInt) | Some(DeclaredKey::Ints(_)) => {
                        self.keys.insert(key.to_string(), DeclaredKey::AnyInt);
                        return Ok(());
                    }
                    Some(_) => {
                        return Err(CfgError::InvalidCheckCfgSpec {
                            spec: spec.to_string(),
                            reason: format!("conflicting declaration for key `{key}`"),
                            span: zero_span(),
                        });
                    }
                }
            }
            let parsed_ints: Result<Vec<i64>, _> = vals.iter().map(|v| v.parse::<i64>()).collect();
            if let Ok(ints) = parsed_ints {
                match self.keys.get_mut(key) {
                    Some(DeclaredKey::Ints(set)) => {
                        for n in ints {
                            set.insert(n);
                        }
                    }
                    Some(DeclaredKey::AnyInt) => {}
                    None => {
                        self.keys.insert(key.to_string(), DeclaredKey::Ints(ints.into_iter().collect()));
                    }
                    Some(_) => {
                        return Err(CfgError::InvalidCheckCfgSpec {
                            spec: spec.to_string(),
                            reason: format!("conflicting declaration for key `{key}`"),
                            span: zero_span(),
                        });
                    }
                }
            } else {
                match self.keys.get_mut(key) {
                    Some(DeclaredKey::Strings(set)) => {
                        for v in vals {
                            set.insert(v.to_string());
                        }
                    }
                    None => {
                        self.keys.insert(
                            key.to_string(),
                            DeclaredKey::Strings(vals.into_iter().map(str::to_string).collect()),
                        );
                    }
                    Some(_) => {
                        return Err(CfgError::InvalidCheckCfgSpec {
                            spec: spec.to_string(),
                            reason: format!("conflicting declaration for key `{key}`"),
                            span: zero_span(),
                        });
                    }
                }
            }
            return Ok(());
        }

        validate_custom_key_name(spec, trimmed)?;
        if let Some(name) = trimmed.strip_prefix("feature.") {
            if !is_valid_cfg_ident(name) {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: format!("invalid feature name `{name}`"),
                    span: zero_span(),
                });
            }
            self.features.insert(name.to_string());
            return Ok(());
        }
        if trimmed == "feature" {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: spec.to_string(),
                reason: "use `feature=NAME1,NAME2` or `feature.NAME`".to_string(),
                span: zero_span(),
            });
        }
        if is_reserved_namespace(trimmed) {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: spec.to_string(),
                reason: format!("`{trimmed}` is in a reserved built-in namespace"),
                span: zero_span(),
            });
        }
        match self.keys.get(trimmed) {
            None | Some(DeclaredKey::Bool) => {
                self.keys.insert(trimmed.to_string(), DeclaredKey::Bool);
                Ok(())
            }
            Some(_) => Err(CfgError::InvalidCheckCfgSpec {
                spec: spec.to_string(),
                reason: format!("conflicting declaration for key `{trimmed}`"),
                span: zero_span(),
            }),
        }
    }
}

/// Complete evaluation context for `@cfg` and `@cfg_attr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfgContext {
    pub target: TargetInfo,
    pub build_profile: String,
    pub build_debug_assertions: bool,
    pub build_test: bool,
    pub build_panic: String,
    pub schema: CheckCfgSchema,
    pub features: BTreeSet<String>,
    pub custom_bools: BTreeSet<String>,
    pub custom_strings: BTreeMap<String, BTreeSet<String>>,
    pub custom_ints: BTreeMap<String, BTreeSet<i64>>,
}

impl CfgContext {
    /// Default host context with `debug` profile, `debug_assertions = true`,
    /// `panic = "abort"`, and no declared custom keys or features.
    pub fn host_default(build_test: bool) -> Self {
        CfgContext {
            target: TargetInfo::host(),
            build_profile: "debug".to_string(),
            build_debug_assertions: true,
            build_test,
            build_panic: "abort".to_string(),
            schema: CheckCfgSchema::default(),
            features: BTreeSet::new(),
            custom_bools: BTreeSet::new(),
            custom_strings: BTreeMap::new(),
            custom_ints: BTreeMap::new(),
        }
    }

    /// Set `build.profile`, updating `build.debug_assertions` unless overridden.
    pub fn set_profile(&mut self, profile: &str, debug_assertions_override: Option<bool>) -> Result<(), CfgError> {
        let trimmed = profile.trim();
        if trimmed.is_empty() {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: format!("--profile {profile}"),
                reason: "profile name cannot be empty".to_string(),
                span: zero_span(),
            });
        }
        self.build_profile = trimmed.to_string();
        self.build_debug_assertions = debug_assertions_override.unwrap_or(trimmed == "debug");
        Ok(())
    }

    /// Set `build.panic`, rejecting strategies other than `"abort"` or `"unwind"`.
    pub fn set_panic(&mut self, strategy: &str) -> Result<(), CfgError> {
        let trimmed = strategy.trim();
        match trimmed {
            "abort" | "unwind" => {
                self.build_panic = trimmed.to_string();
                Ok(())
            }
            other => Err(CfgError::UnknownBuiltinPredicate {
                key: "build.panic".to_string(),
                detail: format!("unsupported panic strategy `{other}`"),
                suggestion: Some("supported values are `\"abort\"` and `\"unwind\"`".to_string()),
                span: zero_span(),
            }),
        }
    }

    /// Activate a feature; errors with `CFG-003` if undeclared via `--check-cfg`.
    pub fn enable_feature(&mut self, name: &str) -> Result<(), CfgError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: format!("--feature {name}"),
                reason: "feature name cannot be empty".to_string(),
                span: zero_span(),
            });
        }
        if !self.schema.features.contains(trimmed) {
            return Err(CfgError::UndeclaredCustomCfg {
                detail: format!("undeclared feature `{trimmed}`"),
                suggestion: Some(format!("declare it with `--check-cfg feature={trimmed}`")),
                span: zero_span(),
            });
        }
        self.features.insert(trimmed.to_string());
        Ok(())
    }

    /// Activate a custom cfg key or `key=value`; errors if undeclared via `--check-cfg`.
    pub fn enable_cfg(&mut self, spec: &str) -> Result<(), CfgError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(CfgError::InvalidCheckCfgSpec {
                spec: spec.to_string(),
                reason: "cfg activation cannot be empty".to_string(),
                span: zero_span(),
            });
        }
        if let Some((raw_key, raw_val)) = trimmed.split_once('=') {
            let key = raw_key.trim();
            let val = strip_optional_quotes(raw_val.trim());
            validate_custom_key_name(spec, key)?;
            if is_reserved_namespace(key) {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: format!("use dedicated flags to set `{key}` instead of `--cfg`"),
                    span: zero_span(),
                });
            }
            if key == "feature" {
                return self.enable_feature(val);
            }
            if key.starts_with("feature.") {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: "use `--feature NAME` or `--cfg feature=NAME`".to_string(),
                    span: zero_span(),
                });
            }
            match self.schema.keys.get(key) {
                None => Err(CfgError::UndeclaredCustomCfg {
                    detail: format!("undeclared custom cfg key `{key}`"),
                    suggestion: Some(format!("declare it with `--check-cfg {key}={val}`")),
                    span: zero_span(),
                }),
                Some(DeclaredKey::Bool) => Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: format!("`{key}` is declared as a bare boolean flag and takes no value"),
                    span: zero_span(),
                }),
                Some(DeclaredKey::Strings(allowed)) => {
                    if !allowed.contains(val) {
                        return Err(CfgError::UndeclaredCustomCfg {
                            detail: format!("undeclared value `{val}` for custom cfg key `{key}`"),
                            suggestion: Some(format!("declare it with `--check-cfg {key}={val}`")),
                            span: zero_span(),
                        });
                    }
                    self.custom_strings
                        .entry(key.to_string())
                        .or_default()
                        .insert(val.to_string());
                    Ok(())
                }
                Some(DeclaredKey::Ints(allowed)) => {
                    let parsed = val.parse::<i64>().map_err(|_| CfgError::InvalidCheckCfgSpec {
                        spec: spec.to_string(),
                        reason: format!("expected an integer value for `{key}`, found `{val}`"),
                        span: zero_span(),
                    })?;
                    if !allowed.contains(&parsed) {
                        return Err(CfgError::UndeclaredCustomCfg {
                            detail: format!("undeclared value `{parsed}` for custom cfg key `{key}`"),
                            suggestion: Some(format!("declare it with `--check-cfg {key}={parsed}`")),
                            span: zero_span(),
                        });
                    }
                    self.custom_ints
                        .entry(key.to_string())
                        .or_default()
                        .insert(parsed);
                    Ok(())
                }
                Some(DeclaredKey::AnyInt) => {
                    let parsed = val.parse::<i64>().map_err(|_| CfgError::InvalidCheckCfgSpec {
                        spec: spec.to_string(),
                        reason: format!("expected an integer value for `{key}`, found `{val}`"),
                        span: zero_span(),
                    })?;
                    self.custom_ints
                        .entry(key.to_string())
                        .or_default()
                        .insert(parsed);
                    Ok(())
                }
            }
        } else {
            validate_custom_key_name(spec, trimmed)?;
            if is_reserved_namespace(trimmed) {
                return Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: format!("use dedicated flags to set `{trimmed}` instead of `--cfg`"),
                    span: zero_span(),
                });
            }
            if let Some(name) = trimmed.strip_prefix("feature.") {
                return self.enable_feature(name);
            }
            match self.schema.keys.get(trimmed) {
                Some(DeclaredKey::Bool) => {
                    self.custom_bools.insert(trimmed.to_string());
                    Ok(())
                }
                Some(_) => Err(CfgError::InvalidCheckCfgSpec {
                    spec: spec.to_string(),
                    reason: format!("`{trimmed}` expects a value (`{trimmed}=...`)"),
                    span: zero_span(),
                }),
                None => Err(CfgError::UndeclaredCustomCfg {
                    detail: format!("undeclared custom cfg key `{trimmed}`"),
                    suggestion: Some(format!("declare it with `--check-cfg {trimmed}`")),
                    span: zero_span(),
                }),
            }
        }
    }

    fn is_custom_present(&self, key: &str) -> bool {
        self.custom_bools.contains(key)
            || self.custom_strings.get(key).is_some_and(|s| !s.is_empty())
            || self.custom_ints.get(key).is_some_and(|s| !s.is_empty())
    }
}

/// Result of running `@cfg` / `@cfg_attr` filtering on one `Program`.
#[derive(Debug, Default)]
pub struct CfgOutcome {
    /// `false` when a file-level `package`-line `@cfg` disabled this module.
    pub kept_module: bool,
    pub errors: Vec<CfgError>,
    pub warnings: Vec<CfgError>,
}

fn zero_span() -> Span {
    Span::new(0, 0, 1, 1)
}

fn strip_optional_quotes(s: &str) -> &str {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn is_valid_cfg_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else { return false };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_valid_cfg_path(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(|seg| {
        let mut chars = seg.chars();
        let Some(first) = chars.next() else { return false };
        (first.is_ascii_alphabetic() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn validate_custom_key_name(spec: &str, key: &str) -> Result<(), CfgError> {
    if !is_valid_cfg_path(key) {
        return Err(CfgError::InvalidCheckCfgSpec {
            spec: spec.to_string(),
            reason: format!("invalid cfg key `{key}`"),
            span: zero_span(),
        });
    }
    Ok(())
}

fn is_reserved_namespace(key: &str) -> bool {
    key == "target" || key.starts_with("target.") || key == "build" || key.starts_with("build.")
}

/// Evaluate `@cfg` / `@cfg_attr` attributes on a parsed program using `ctx`.
///
/// When `is_entry` is `true`, a false `package`-line `@cfg` emits `CFG-006`.
/// When `is_entry` is `false`, a false `package`-line `@cfg` returns
/// `kept_module = false` with no error so the module loader can drop the module.
pub fn filter_program_with_cfg<'ast>(
    arena: &'ast AstArena,
    program: &mut Program<'ast>,
    ctx: &CfgContext,
    is_entry: bool,
) -> CfgOutcome {
    let mut outcome = CfgOutcome {
        kept_module: true,
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    if let Some(mut pkg) = program.package {
        match process_attrs(arena, pkg.attributes, ctx, &mut outcome, 0) {
            Some(expanded) => {
                pkg.attributes = expanded;
                program.package = Some(pkg);
            }
            None => {
                outcome.kept_module = false;
                if is_entry {
                    outcome.errors.push(CfgError::EntryDisabled { span: pkg.span });
                }
                return outcome;
            }
        }
    }

    program.imports = filter_imports(arena, program.imports, ctx, &mut outcome);
    program.items = filter_items(arena, program.items, ctx, &mut outcome);
    outcome
}

/// Backwards-compatible three-valued `@cfg` filter for `build.test` only.
///
/// Unknown or undecided predicates return `None` and keep the annotated item.
pub fn eval_cfg_build_test(attrs: &[Attribute<'_>], build_test: bool) -> bool {
    for attr in attrs {
        if attr.name != "cfg" || attr.args.len() != 1 {
            continue;
        }
        if eval_arg_build_test(&attr.args[0], build_test) == Some(false) {
            return false;
        }
    }
    true
}

fn eval_arg_build_test(arg: &AttrArg<'_>, build_test: bool) -> Option<bool> {
    match *arg {
        AttrArg::Ident("build.test") => Some(build_test),
        AttrArg::Nested { name: "not", args } if args.len() == 1 => {
            eval_arg_build_test(&args[0], build_test).map(|b| !b)
        }
        AttrArg::Nested { name: "all", args } => {
            if args.is_empty() {
                return None;
            }
            let mut all_true = true;
            for inner in args {
                match eval_arg_build_test(inner, build_test) {
                    Some(false) => return Some(false),
                    Some(true) => {}
                    None => all_true = false,
                }
            }
            if all_true { Some(true) } else { None }
        }
        AttrArg::Nested { name: "any", args } => {
            if args.is_empty() {
                return None;
            }
            let mut all_false = true;
            for inner in args {
                match eval_arg_build_test(inner, build_test) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => all_false = false,
                }
            }
            if all_false { Some(false) } else { None }
        }
        _ => None,
    }
}

/// Backwards-compatible wrapper that evaluates only `build.test`.
pub fn filter_program_build_test<'ast>(
    arena: &'ast AstArena,
    program: &mut Program<'ast>,
    build_test: bool,
) {
    program.imports = filter_imports_bt(arena, program.imports, build_test);
    program.items = filter_items_bt(arena, program.items, build_test);
}

// ── Attribute evaluation & @cfg_attr expansion ───────────────────────────────

fn process_attrs<'ast>(
    arena: &'ast AstArena,
    attrs: &'ast [Attribute<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
    depth: usize,
) -> Option<&'ast [Attribute<'ast>]> {
    if attrs.is_empty() {
        return Some(attrs);
    }
    let has_cfg = attrs.iter().any(|a| a.name == "cfg" || a.name == "cfg_attr");
    if !has_cfg {
        return Some(attrs);
    }
    let mut kept = true;
    let mut out: Vec<Attribute<'ast>> = Vec::with_capacity(attrs.len());
    for attr in attrs {
        expand_one_attr(attr, ctx, outcome, depth, &mut kept, &mut out);
    }
    if kept {
        Some(arena.alloc_slice_copy(&out))
    } else {
        None
    }
}

fn expand_one_attr<'ast>(
    attr: &Attribute<'ast>,
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
    depth: usize,
    kept: &mut bool,
    out: &mut Vec<Attribute<'ast>>,
) {
    match attr.name {
        "cfg" => {
            if attr.args.len() != 1 {
                outcome.errors.push(CfgError::InvalidPredicate {
                    message: "`@cfg` expects exactly one predicate".to_string(),
                    suggestion: Some("combine predicates with `all(..)` or `any(..)`".to_string()),
                    span: attr.span,
                });
                return;
            }
            if !eval_predicate(&attr.args[0], attr.span, ctx, outcome) {
                *kept = false;
            }
        }
        "cfg_attr" => {
            if depth >= MAX_CFG_ATTR_DEPTH {
                outcome.errors.push(CfgError::CfgAttrRecursion {
                    limit: MAX_CFG_ATTR_DEPTH,
                    span: attr.span,
                });
                return;
            }
            let Some((pred, rest)) = attr.args.split_first() else {
                outcome.errors.push(CfgError::InvalidPredicate {
                    message: "`@cfg_attr` expects a predicate followed by attributes".to_string(),
                    suggestion: Some("write `@cfg_attr(predicate, attr, ...)`".to_string()),
                    span: attr.span,
                });
                return;
            };
            if eval_predicate(pred, attr.span, ctx, outcome) {
                for added in rest {
                    match *added {
                        AttrArg::Ident(name) => {
                            let expanded = Attribute { name, args: &[], span: attr.span };
                            expand_one_attr(&expanded, ctx, outcome, depth + 1, kept, out);
                        }
                        AttrArg::Nested { name, args } => {
                            let expanded = Attribute { name, args, span: attr.span };
                            expand_one_attr(&expanded, ctx, outcome, depth + 1, kept, out);
                        }
                        _ => {
                            outcome.errors.push(CfgError::InvalidPredicate {
                                message: "expected an attribute name inside `@cfg_attr`".to_string(),
                                suggestion: Some("write attributes as `name` or `name(args)`".to_string()),
                                span: attr.span,
                            });
                        }
                    }
                }
            }
        }
        _ => out.push(*attr),
    }
}

fn tier_override_from_attrs(attrs: &[Attribute<'_>]) -> Option<TierAnnotation> {
    let mut tier = None;
    for attr in attrs {
        if attr.name == "tier" && attr.args.len() == 1 {
            if let AttrArg::Ident(name) = attr.args[0] {
                tier = match name {
                    "high" => Some(TierAnnotation::High),
                    "mid" => Some(TierAnnotation::Mid),
                    "low" => Some(TierAnnotation::Low),
                    _ => tier,
                };
            }
        }
    }
    tier
}

/// Evaluate one `@cfg` predicate, collecting all errors and warnings even in
/// inactive branches so misspellings and undeclared keys are always caught.
fn eval_predicate(arg: &AttrArg<'_>, span: Span, ctx: &CfgContext, outcome: &mut CfgOutcome) -> bool {
    match *arg {
        AttrArg::Bool(b) => b,
        AttrArg::Ident("true") => true,
        AttrArg::Ident("false") => false,
        AttrArg::Nested { name: "not", args } => {
            if args.len() != 1 {
                outcome.errors.push(CfgError::InvalidPredicate {
                    message: "`not(..)` takes exactly one predicate".to_string(),
                    suggestion: Some("negate a group with `not(any(..))` or `not(all(..))`".to_string()),
                    span,
                });
                return true;
            }
            !eval_predicate(&args[0], span, ctx, outcome)
        }
        AttrArg::Nested { name: "all", args } => {
            let mut result = true;
            for inner in args {
                if !eval_predicate(inner, span, ctx, outcome) {
                    result = false;
                }
            }
            result
        }
        AttrArg::Nested { name: "any", args } => {
            let mut result = false;
            for inner in args {
                if eval_predicate(inner, span, ctx, outcome) {
                    result = true;
                }
            }
            result
        }
        AttrArg::Ident(key) => eval_bare_key(key, span, ctx, outcome),
        AttrArg::Named { key, op, value } => eval_named(key, op, value, span, ctx, outcome),
        _ => {
            outcome.errors.push(CfgError::InvalidPredicate {
                message: "unsupported cfg predicate form".to_string(),
                suggestion: Some("use `true`, `false`, a key, `key = value`, `not(..)`, `all(..)`, or `any(..)`".to_string()),
                span,
            });
            true
        }
    }
}

fn eval_bare_key(key: &str, span: Span, ctx: &CfgContext, outcome: &mut CfgOutcome) -> bool {
    match key {
        "build.test" => return ctx.build_test,
        "build.debug_assertions" => return ctx.build_debug_assertions,
        "build.profile" | "build.panic" => {
            outcome.errors.push(CfgError::InvalidPredicate {
                message: format!("`{key}` requires a string comparison"),
                suggestion: Some(format!("write `{key} = \"...\"`")),
                span,
            });
            return true;
        }
        _ => {}
    }

    if let Some(name) = key.strip_prefix("feature.") {
        if !ctx.schema.features.contains(name) {
            outcome.errors.push(CfgError::UndeclaredCustomCfg {
                detail: format!("undeclared feature `{name}`"),
                suggestion: Some(format!("declare it with `--check-cfg feature={name}`")),
                span,
            });
            return true;
        }
        return ctx.features.contains(name);
    }

    if key == "feature" {
        outcome.errors.push(CfgError::InvalidPredicate {
            message: "`feature` requires a feature name comparison".to_string(),
            suggestion: Some("write `feature = \"name\"` or `feature.name`".to_string()),
            span,
        });
        return true;
    }

    if is_reserved_namespace(key) {
        if matches!(
            key,
            "target.os"
                | "target.os.family"
                | "target.os.version"
                | "target.os.api_level"
                | "target.cpu.arch"
                | "target.cpu.model"
                | "target.cpu.feature"
                | "target.cpu.pointer_width"
                | "target.cpu.endian"
                | "target.cpu.atomic"
                | "target.cpu.atomic_aligned"
                | "target.abi"
                | "target.abi.variant"
                | "target.vendor"
                | "target.object_format"
                | "target.triple"
        ) {
            if key == "target.triple" {
                outcome.warnings.push(CfgError::TargetTripleBrittle { span });
            }
            outcome.errors.push(CfgError::InvalidPredicate {
                message: format!("`{key}` requires a value comparison"),
                suggestion: Some(format!("compare `{key}` with `=`, `==`, or `!=`")),
                span,
            });
        } else {
            outcome.errors.push(CfgError::UnknownBuiltinPredicate {
                key: key.to_string(),
                detail: "not a recognized built-in predicate".to_string(),
                suggestion: None,
                span,
            });
        }
        return true;
    }

    match ctx.schema.keys.get(key) {
        Some(DeclaredKey::Bool) => ctx.custom_bools.contains(key),
        Some(_) => ctx.is_custom_present(key),
        None => {
            outcome.errors.push(CfgError::UndeclaredCustomCfg {
                detail: format!("undeclared custom cfg key `{key}`"),
                suggestion: Some(format!("declare it with `--check-cfg {key}`")),
                span,
            });
            true
        }
    }
}

fn eval_named(
    key: &str,
    op: AttrOp,
    value: AttrValue<'_>,
    span: Span,
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> bool {
    let is_eq_ne = matches!(op, AttrOp::Eq | AttrOp::Ne);
    match key {
        "build.test" | "build.debug_assertions" => {
            outcome.errors.push(CfgError::InvalidPredicate {
                message: format!("`{key}` is a boolean predicate and takes no comparison"),
                suggestion: Some(format!("write `{key}` or `not({key})`")),
                span,
            });
            true
        }
        "build.profile" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.build_profile == s, op)
        }
        "build.panic" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            if s != "abort" && s != "unwind" {
                outcome.errors.push(CfgError::UnknownBuiltinPredicate {
                    key: key.to_string(),
                    detail: format!("unsupported panic strategy `{s}`"),
                    suggestion: Some("supported values are `\"abort\"` and `\"unwind\"`".to_string()),
                    span,
                });
                return true;
            }
            compare_eq_ne(ctx.build_panic == s, op)
        }
        "target.os" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.os == s, op)
        }
        "target.os.family" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            if !matches!(s, "unix" | "windows" | "wasm") {
                outcome.errors.push(CfgError::UnknownBuiltinPredicate {
                    key: key.to_string(),
                    detail: format!("unknown OS family `{s}`"),
                    suggestion: Some("supported values are `\"unix\"`, `\"windows\"`, and `\"wasm\"`".to_string()),
                    span,
                });
                return true;
            }
            compare_eq_ne(ctx.target.os_family == s, op)
        }
        "target.os.version" => {
            let AttrValue::Str(s) = value else {
                outcome.errors.push(CfgError::InvalidPredicate {
                    message: "`target.os.version` expects a string version like `\"13.2\"`".to_string(),
                    suggestion: None,
                    span,
                });
                return true;
            };
            let Some(rhs) = parse_version_components(s) else {
                outcome.errors.push(CfgError::InvalidPredicate {
                    message: format!("invalid numeric OS version `{s}`"),
                    suggestion: Some("use dot-separated non-negative integers, e.g. `\"13.2\"`".to_string()),
                    span,
                });
                return true;
            };
            let Some(actual) = ctx.target.os_version.as_deref().and_then(parse_version_components) else {
                return op == AttrOp::Ne;
            };
            compare_ord(cmp_version_components(&actual, &rhs), op)
        }
        "target.os.api_level" => {
            let Some(rhs) = expect_int(key, value, span, outcome) else { return true };
            let Some(actual) = ctx.target.os_api_level else {
                return op == AttrOp::Ne;
            };
            compare_ord(actual.cmp(&rhs), op)
        }
        "target.cpu.arch" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.cpu_arch == s, op)
        }
        "target.cpu.model" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            if s == "baseline" || s == "native" {
                outcome.errors.push(CfgError::UnknownBuiltinPredicate {
                    key: key.to_string(),
                    detail: format!("`{s}` is a `--cpu` selection option, not a concrete CPU model cfg value"),
                    suggestion: Some("compare against a concrete model name such as `\"x86-64\"` or `\"generic\"`".to_string()),
                    span,
                });
                return true;
            }
            compare_eq_ne(ctx.target.cpu_model == s, op)
        }
        "target.cpu.feature" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.cpu_features.contains(s), op)
        }
        "target.cpu.pointer_width" => {
            let Some(rhs) = expect_int(key, value, span, outcome) else { return true };
            compare_ord(ctx.target.pointer_width.cmp(&rhs), op)
        }
        "target.cpu.endian" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            if !matches!(s, "little" | "big") {
                outcome.errors.push(CfgError::UnknownBuiltinPredicate {
                    key: key.to_string(),
                    detail: format!("unknown endianness `{s}`"),
                    suggestion: Some("supported values are `\"little\"` and `\"big\"`".to_string()),
                    span,
                });
                return true;
            }
            compare_eq_ne(ctx.target.endian == s, op)
        }
        "target.cpu.atomic" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.atomics.contains(s), op)
        }
        "target.cpu.atomic_aligned" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.atomic_aligned.contains(s), op)
        }
        "target.abi" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.abi == s, op)
        }
        "target.abi.variant" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.abi_variant.as_deref() == Some(s), op)
        }
        "target.vendor" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.vendor == s, op)
        }
        "target.object_format" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.object_format == s, op)
        }
        "target.triple" => {
            outcome.warnings.push(CfgError::TargetTripleBrittle { span });
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            compare_eq_ne(ctx.target.triple == s, op)
        }
        "feature" => {
            let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
            if !ctx.schema.features.contains(s) {
                outcome.errors.push(CfgError::UndeclaredCustomCfg {
                    detail: format!("undeclared feature `{s}`"),
                    suggestion: Some(format!("declare it with `--check-cfg feature={s}`")),
                    span,
                });
                return true;
            }
            compare_eq_ne(ctx.features.contains(s), op)
        }
        _ => {
            if is_reserved_namespace(key) {
                outcome.errors.push(CfgError::UnknownBuiltinPredicate {
                    key: key.to_string(),
                    detail: "not a recognized built-in predicate".to_string(),
                    suggestion: None,
                    span,
                });
                return true;
            }
            match ctx.schema.keys.get(key) {
                None => {
                    outcome.errors.push(CfgError::UndeclaredCustomCfg {
                        detail: format!("undeclared custom cfg key `{key}`"),
                        suggestion: Some(format!("declare it with `--check-cfg {key}=...`")),
                        span,
                    });
                    true
                }
                Some(DeclaredKey::Bool) => {
                    outcome.errors.push(CfgError::InvalidPredicate {
                        message: format!("`{key}` is declared as a bare boolean flag and takes no comparison"),
                        suggestion: Some(format!("write `{key}` or `not({key})`")),
                        span,
                    });
                    true
                }
                Some(DeclaredKey::Strings(allowed)) => {
                    let Some(s) = expect_str_eq_ne(key, op, value, span, outcome) else { return true };
                    if !allowed.contains(s) {
                        outcome.errors.push(CfgError::UndeclaredCustomCfg {
                            detail: format!("undeclared value `{s}` for custom cfg key `{key}`"),
                            suggestion: Some(format!("declare it with `--check-cfg {key}={s}`")),
                            span,
                        });
                        return true;
                    }
                    let present = ctx.custom_strings.get(key).is_some_and(|set| set.contains(s));
                    compare_eq_ne(present, op)
                }
                Some(DeclaredKey::Ints(allowed)) => {
                    let Some(n) = expect_int(key, value, span, outcome) else { return true };
                    if !allowed.contains(&n) {
                        outcome.errors.push(CfgError::UndeclaredCustomCfg {
                            detail: format!("undeclared value `{n}` for custom cfg key `{key}`"),
                            suggestion: Some(format!("declare it with `--check-cfg {key}={n}`")),
                            span,
                        });
                        return true;
                    }
                    eval_custom_int(ctx, key, op, n, is_eq_ne)
                }
                Some(DeclaredKey::AnyInt) => {
                    let Some(n) = expect_int(key, value, span, outcome) else { return true };
                    eval_custom_int(ctx, key, op, n, is_eq_ne)
                }
            }
        }
    }
}

fn eval_custom_int(ctx: &CfgContext, key: &str, op: AttrOp, rhs: i64, is_eq_ne: bool) -> bool {
    let Some(values) = ctx.custom_ints.get(key) else {
        return op == AttrOp::Ne;
    };
    if is_eq_ne {
        compare_eq_ne(values.contains(&rhs), op)
    } else {
        values.iter().any(|&v| compare_ord(v.cmp(&rhs), op))
    }
}

fn expect_str_eq_ne<'a>(
    key: &str,
    op: AttrOp,
    value: AttrValue<'a>,
    span: Span,
    outcome: &mut CfgOutcome,
) -> Option<&'a str> {
    if !matches!(op, AttrOp::Eq | AttrOp::Ne) {
        outcome.errors.push(CfgError::InvalidPredicate {
            message: format!("ordered comparison is not supported on string predicate `{key}`"),
            suggestion: Some(format!("use `=`, `==`, or `!=` with `{key}`")),
            span,
        });
        return None;
    }
    match value {
        AttrValue::Str(s) => Some(s),
        _ => {
            outcome.errors.push(CfgError::InvalidPredicate {
                message: format!("`{key}` expects a string literal value"),
                suggestion: None,
                span,
            });
            None
        }
    }
}

fn expect_int(key: &str, value: AttrValue<'_>, span: Span, outcome: &mut CfgOutcome) -> Option<i64> {
    match value {
        AttrValue::Int(n) => Some(n),
        _ => {
            outcome.errors.push(CfgError::InvalidPredicate {
                message: format!("`{key}` expects an integer literal value"),
                suggestion: None,
                span,
            });
            None
        }
    }
}

fn compare_eq_ne(equal: bool, op: AttrOp) -> bool {
    match op {
        AttrOp::Eq => equal,
        AttrOp::Ne => !equal,
        _ => false,
    }
}

fn compare_ord(ord: std::cmp::Ordering, op: AttrOp) -> bool {
    use std::cmp::Ordering;
    match op {
        AttrOp::Eq => ord == Ordering::Equal,
        AttrOp::Ne => ord != Ordering::Equal,
        AttrOp::Lt => ord == Ordering::Less,
        AttrOp::Le => matches!(ord, Ordering::Less | Ordering::Equal),
        AttrOp::Gt => ord == Ordering::Greater,
        AttrOp::Ge => matches!(ord, Ordering::Greater | Ordering::Equal),
    }
}

fn parse_version_components(version: &str) -> Option<Vec<u64>> {
    if version.is_empty() {
        return None;
    }
    version.split('.').map(|part| part.parse::<u64>().ok()).collect()
}

fn cmp_version_components(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for i in 0..len {
        let lhs = a.get(i).copied().unwrap_or(0);
        let rhs = b.get(i).copied().unwrap_or(0);
        match lhs.cmp(&rhs) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

// ── Full AST filtering ───────────────────────────────────────────────────────

fn filter_imports<'ast>(
    arena: &'ast AstArena,
    imports: &'ast [Import<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [Import<'ast>] {
    if imports.is_empty() {
        return imports;
    }
    let mut kept = arena.vec_with_capacity::<Import<'ast>>(imports.len());
    for imp in imports {
        if let Some(attrs) = process_attrs(arena, imp.attributes, ctx, outcome, 0) {
            let mut updated = *imp;
            updated.attributes = attrs;
            kept.push(updated);
        }
    }
    kept.into_bump_slice()
}

fn filter_items<'ast>(
    arena: &'ast AstArena,
    items: &'ast [Item<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [Item<'ast>] {
    if items.is_empty() {
        return items;
    }
    let mut kept = arena.vec_with_capacity::<Item<'ast>>(items.len());
    for item in items {
        let updated = match *item {
            Item::Function(mut f) => {
                let Some(attrs) = process_attrs(arena, f.attributes, ctx, outcome, 0) else { continue };
                if let Some(t) = tier_override_from_attrs(attrs) {
                    f.tier = t;
                }
                f.attributes = attrs;
                Item::Function(f)
            }
            Item::Struct(mut s) => {
                let Some(attrs) = process_attrs(arena, s.attributes, ctx, outcome, 0) else { continue };
                s.attributes = attrs;
                s.members = filter_struct_members(arena, s.members, ctx, outcome);
                Item::Struct(s)
            }
            Item::Enum(mut e) => {
                let Some(attrs) = process_attrs(arena, e.attributes, ctx, outcome, 0) else { continue };
                e.attributes = attrs;
                e.variants = filter_enum_variants(arena, e.variants, ctx, outcome);
                Item::Enum(e)
            }
            Item::Trait(mut t) => {
                let Some(attrs) = process_attrs(arena, t.attributes, ctx, outcome, 0) else { continue };
                t.attributes = attrs;
                t.items = filter_trait_items(arena, t.items, ctx, outcome);
                Item::Trait(t)
            }
            Item::Impl(mut i) => {
                let Some(attrs) = process_attrs(arena, i.attributes, ctx, outcome, 0) else { continue };
                i.attributes = attrs;
                i.methods = filter_methods(arena, i.methods, ctx, outcome);
                Item::Impl(i)
            }
            Item::Extend(mut e) => {
                let Some(attrs) = process_attrs(arena, e.attributes, ctx, outcome, 0) else { continue };
                e.attributes = attrs;
                e.methods = filter_methods(arena, e.methods, ctx, outcome);
                Item::Extend(e)
            }
            Item::Const(mut c) => {
                let Some(attrs) = process_attrs(arena, c.attributes, ctx, outcome, 0) else { continue };
                c.attributes = attrs;
                Item::Const(c)
            }
            Item::Static(mut s) => {
                let Some(attrs) = process_attrs(arena, s.attributes, ctx, outcome, 0) else { continue };
                s.attributes = attrs;
                Item::Static(s)
            }
            Item::TypeAlias(mut a) => {
                let Some(attrs) = process_attrs(arena, a.attributes, ctx, outcome, 0) else { continue };
                a.attributes = attrs;
                Item::TypeAlias(a)
            }
        };
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_struct_members<'ast>(
    arena: &'ast AstArena,
    members: &'ast [StructMember<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [StructMember<'ast>] {
    if members.is_empty() {
        return members;
    }
    let mut kept = arena.vec_with_capacity::<StructMember<'ast>>(members.len());
    for member in members {
        match *member {
            StructMember::Field(mut f) => {
                let Some(attrs) = process_attrs(arena, f.attributes, ctx, outcome, 0) else { continue };
                f.attributes = attrs;
                kept.push(StructMember::Field(f));
            }
            StructMember::Method(mut m) => {
                let Some(attrs) = process_attrs(arena, m.attributes, ctx, outcome, 0) else { continue };
                if let Some(t) = tier_override_from_attrs(attrs) {
                    m.tier = t;
                }
                m.attributes = attrs;
                kept.push(StructMember::Method(m));
            }
            StructMember::Property(mut p) => {
                let Some(attrs) = process_attrs(arena, p.attributes, ctx, outcome, 0) else { continue };
                p.attributes = attrs;
                kept.push(StructMember::Property(p));
            }
        }
    }
    kept.into_bump_slice()
}

fn filter_fields<'ast>(
    arena: &'ast AstArena,
    fields: &'ast [FieldDecl<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [FieldDecl<'ast>] {
    if fields.is_empty() {
        return fields;
    }
    let mut kept = arena.vec_with_capacity::<FieldDecl<'ast>>(fields.len());
    for field in fields {
        let Some(attrs) = process_attrs(arena, field.attributes, ctx, outcome, 0) else { continue };
        let mut updated = *field;
        updated.attributes = attrs;
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_enum_variants<'ast>(
    arena: &'ast AstArena,
    variants: &'ast [EnumVariant<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [EnumVariant<'ast>] {
    if variants.is_empty() {
        return variants;
    }
    let mut kept = arena.vec_with_capacity::<EnumVariant<'ast>>(variants.len());
    for variant in variants {
        let Some(attrs) = process_attrs(arena, variant.attributes, ctx, outcome, 0) else { continue };
        let mut updated = *variant;
        updated.attributes = attrs;
        if let EnumVariantPayload::Struct(fields) = updated.payload {
            updated.payload = EnumVariantPayload::Struct(filter_fields(arena, fields, ctx, outcome));
        }
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_trait_items<'ast>(
    arena: &'ast AstArena,
    items: &'ast [TraitItem<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [TraitItem<'ast>] {
    if items.is_empty() {
        return items;
    }
    let mut kept = arena.vec_with_capacity::<TraitItem<'ast>>(items.len());
    for item in items {
        match *item {
            TraitItem::MethodSig(mut sig) => {
                let Some(attrs) = process_attrs(arena, sig.attributes, ctx, outcome, 0) else { continue };
                if let Some(t) = tier_override_from_attrs(attrs) {
                    sig.tier = t;
                }
                sig.attributes = attrs;
                kept.push(TraitItem::MethodSig(sig));
            }
            TraitItem::DefaultMethod(mut m) => {
                let Some(attrs) = process_attrs(arena, m.attributes, ctx, outcome, 0) else { continue };
                if let Some(t) = tier_override_from_attrs(attrs) {
                    m.tier = t;
                }
                m.attributes = attrs;
                kept.push(TraitItem::DefaultMethod(m));
            }
            TraitItem::AssociatedType { name, attributes, span } => {
                let Some(attrs) = process_attrs(arena, attributes, ctx, outcome, 0) else { continue };
                kept.push(TraitItem::AssociatedType { name, attributes: attrs, span });
            }
        }
    }
    kept.into_bump_slice()
}

fn filter_methods<'ast>(
    arena: &'ast AstArena,
    methods: &'ast [MethodDecl<'ast>],
    ctx: &CfgContext,
    outcome: &mut CfgOutcome,
) -> &'ast [MethodDecl<'ast>] {
    if methods.is_empty() {
        return methods;
    }
    let mut kept = arena.vec_with_capacity::<MethodDecl<'ast>>(methods.len());
    for method in methods {
        let Some(attrs) = process_attrs(arena, method.attributes, ctx, outcome, 0) else { continue };
        let mut updated = *method;
        if let Some(t) = tier_override_from_attrs(attrs) {
            updated.tier = t;
        }
        updated.attributes = attrs;
        kept.push(updated);
    }
    kept.into_bump_slice()
}

// ── Backwards-compatible build.test-only helpers ──────────────────────────────

fn filter_imports_bt<'ast>(
    arena: &'ast AstArena,
    imports: &'ast [Import<'ast>],
    build_test: bool,
) -> &'ast [Import<'ast>] {
    if imports.is_empty() {
        return imports;
    }
    let mut kept = arena.vec_with_capacity::<Import<'ast>>(imports.len());
    for imp in imports {
        if eval_cfg_build_test(imp.attributes, build_test) {
            kept.push(*imp);
        }
    }
    kept.into_bump_slice()
}

fn filter_items_bt<'ast>(
    arena: &'ast AstArena,
    items: &'ast [Item<'ast>],
    build_test: bool,
) -> &'ast [Item<'ast>] {
    if items.is_empty() {
        return items;
    }
    let mut kept = arena.vec_with_capacity::<Item<'ast>>(items.len());
    for item in items {
        let keep = match *item {
            Item::Function(f) => eval_cfg_build_test(f.attributes, build_test),
            Item::Struct(s) => eval_cfg_build_test(s.attributes, build_test),
            Item::Enum(e) => eval_cfg_build_test(e.attributes, build_test),
            Item::Trait(t) => eval_cfg_build_test(t.attributes, build_test),
            Item::Impl(i) => eval_cfg_build_test(i.attributes, build_test),
            Item::Extend(e) => eval_cfg_build_test(e.attributes, build_test),
            Item::Const(c) => eval_cfg_build_test(c.attributes, build_test),
            Item::Static(s) => eval_cfg_build_test(s.attributes, build_test),
            Item::TypeAlias(a) => eval_cfg_build_test(a.attributes, build_test),
        };
        if !keep {
            continue;
        }
        let updated = match *item {
            Item::Struct(mut s) => {
                s.members = filter_struct_members_bt(arena, s.members, build_test);
                Item::Struct(s)
            }
            Item::Enum(mut e) => {
                e.variants = filter_enum_variants_bt(arena, e.variants, build_test);
                Item::Enum(e)
            }
            Item::Trait(mut t) => {
                t.items = filter_trait_items_bt(arena, t.items, build_test);
                Item::Trait(t)
            }
            Item::Impl(mut i) => {
                i.methods = filter_methods_bt(arena, i.methods, build_test);
                Item::Impl(i)
            }
            Item::Extend(mut e) => {
                e.methods = filter_methods_bt(arena, e.methods, build_test);
                Item::Extend(e)
            }
            other => other,
        };
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_struct_members_bt<'ast>(
    arena: &'ast AstArena,
    members: &'ast [StructMember<'ast>],
    build_test: bool,
) -> &'ast [StructMember<'ast>] {
    if members.is_empty() {
        return members;
    }
    let mut kept = arena.vec_with_capacity::<StructMember<'ast>>(members.len());
    for member in members {
        let keep = match *member {
            StructMember::Field(f) => eval_cfg_build_test(f.attributes, build_test),
            StructMember::Method(m) => eval_cfg_build_test(m.attributes, build_test),
            StructMember::Property(p) => eval_cfg_build_test(p.attributes, build_test),
        };
        if keep {
            kept.push(*member);
        }
    }
    kept.into_bump_slice()
}

fn filter_fields_bt<'ast>(
    arena: &'ast AstArena,
    fields: &'ast [FieldDecl<'ast>],
    build_test: bool,
) -> &'ast [FieldDecl<'ast>] {
    if fields.is_empty() {
        return fields;
    }
    let mut kept = arena.vec_with_capacity::<FieldDecl<'ast>>(fields.len());
    for field in fields {
        if eval_cfg_build_test(field.attributes, build_test) {
            kept.push(*field);
        }
    }
    kept.into_bump_slice()
}

fn filter_enum_variants_bt<'ast>(
    arena: &'ast AstArena,
    variants: &'ast [EnumVariant<'ast>],
    build_test: bool,
) -> &'ast [EnumVariant<'ast>] {
    if variants.is_empty() {
        return variants;
    }
    let mut kept = arena.vec_with_capacity::<EnumVariant<'ast>>(variants.len());
    for variant in variants {
        if !eval_cfg_build_test(variant.attributes, build_test) {
            continue;
        }
        let mut updated = *variant;
        if let EnumVariantPayload::Struct(fields) = updated.payload {
            updated.payload = EnumVariantPayload::Struct(filter_fields_bt(arena, fields, build_test));
        }
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_trait_items_bt<'ast>(
    arena: &'ast AstArena,
    items: &'ast [TraitItem<'ast>],
    build_test: bool,
) -> &'ast [TraitItem<'ast>] {
    if items.is_empty() {
        return items;
    }
    let mut kept = arena.vec_with_capacity::<TraitItem<'ast>>(items.len());
    for item in items {
        let keep = match *item {
            TraitItem::MethodSig(sig) => eval_cfg_build_test(sig.attributes, build_test),
            TraitItem::DefaultMethod(m) => eval_cfg_build_test(m.attributes, build_test),
            TraitItem::AssociatedType { attributes, .. } => {
                eval_cfg_build_test(attributes, build_test)
            }
        };
        if keep {
            kept.push(*item);
        }
    }
    kept.into_bump_slice()
}

fn filter_methods_bt<'ast>(
    arena: &'ast AstArena,
    methods: &'ast [MethodDecl<'ast>],
    build_test: bool,
) -> &'ast [MethodDecl<'ast>] {
    if methods.is_empty() {
        return methods;
    }
    let mut kept = arena.vec_with_capacity::<MethodDecl<'ast>>(methods.len());
    for method in methods {
        if eval_cfg_build_test(method.attributes, build_test) {
            kept.push(*method);
        }
    }
    kept.into_bump_slice()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::common::{AttrOp, AttrValue, Span, TierAnnotation, Visibility};
    use crate::ast::declarations::{
        EnumDecl, ExtendDecl, FunctionDecl, ImplBlock, StructDecl, TraitDecl,
    };
    use crate::ast::root::{ImportKind, PackageDecl, Program};
    use crate::ast::statements::Block;
    use crate::ast::types::{Type, TypeKind};
    use crate::error_management::Diagnosable;

    fn sp() -> Span {
        Span::new(0, 0, 1, 1)
    }

    fn cfg<'a>(arena: &'a AstArena, arg: AttrArg<'a>) -> &'a [Attribute<'a>] {
        let args = arena.alloc_slice_copy(&[arg]);
        arena.alloc_slice_copy(&[Attribute { name: "cfg", args, span: sp() }])
    }

    fn test_fn<'a>(name: &'a str, attributes: &'a [Attribute<'a>]) -> Item<'a> {
        Item::Function(FunctionDecl {
            attributes,
            tier: TierAnnotation::High,
            visibility: Visibility::Private,
            is_async: false,
            name,
            lifetime_params: &[],
            generic_params: &[],
            params: &[],
            return_type: None,
            body: Block::empty(sp()),
            span: sp(),
        })
    }

    fn test_method<'a>(name: &'a str, attributes: &'a [Attribute<'a>]) -> MethodDecl<'a> {
        MethodDecl {
            attributes,
            tier: TierAnnotation::High,
            visibility: Visibility::Private,
            is_async: false,
            name,
            generic_params: &[],
            params: &[],
            return_type: None,
            body: Block::empty(sp()),
            span: sp(),
        }
    }

    #[test]
    fn evaluates_build_test_and_boolean_compositions() {
        let arena = AstArena::new();
        let bt = AttrArg::Ident("build.test");
        let not_bt = AttrArg::Nested { name: "not", args: arena.alloc_slice_copy(&[bt]) };
        let other = AttrArg::Named {
            key: "target.os",
            op: AttrOp::Eq,
            value: AttrValue::Str("linux"),
        };

        assert!(!eval_cfg_build_test(cfg(&arena, bt), false));
        assert!(eval_cfg_build_test(cfg(&arena, bt), true));
        assert!(eval_cfg_build_test(cfg(&arena, not_bt), false));
        assert!(!eval_cfg_build_test(cfg(&arena, not_bt), true));

        let all_bt_other =
            AttrArg::Nested { name: "all", args: arena.alloc_slice_copy(&[bt, other]) };
        assert!(!eval_cfg_build_test(cfg(&arena, all_bt_other), false));
        assert!(eval_cfg_build_test(cfg(&arena, all_bt_other), true));

        let any_not_bt_other =
            AttrArg::Nested { name: "any", args: arena.alloc_slice_copy(&[not_bt, other]) };
        assert!(eval_cfg_build_test(cfg(&arena, any_not_bt_other), false));
        assert!(eval_cfg_build_test(cfg(&arena, any_not_bt_other), true));

        assert!(eval_cfg_build_test(cfg(&arena, AttrArg::Bool(false)), false));
        assert!(eval_cfg_build_test(
            cfg(&arena, AttrArg::Nested { name: "any", args: &[] }),
            false,
        ));
        assert!(eval_cfg_build_test(
            cfg(&arena, AttrArg::Nested { name: "all", args: &[] }),
            false,
        ));
    }

    #[test]
    fn filters_imports_items_and_nested_members() {
        let arena = AstArena::new();
        let bt = cfg(&arena, AttrArg::Ident("build.test"));
        let not_bt = cfg(
            &arena,
            AttrArg::Nested {
                name: "not",
                args: arena.alloc_slice_copy(&[AttrArg::Ident("build.test")]),
            },
        );
        let int_ty = arena.alloc(Type { kind: TypeKind::Int, span: sp() });
        let path = arena.alloc_slice_copy(&["test_helper"]);
        let imports = arena.alloc_slice_copy(&[
            Import {
                visibility: Visibility::Private,
                attributes: bt,
                kind: ImportKind::Summon { path, alias: None },
                span: sp(),
            },
            Import {
                visibility: Visibility::Private,
                attributes: not_bt,
                kind: ImportKind::Summon { path, alias: None },
                span: sp(),
            },
        ]);

        let s_members = arena.alloc_slice_copy(&[
            StructMember::Field(FieldDecl {
                attributes: bt,
                visibility: Visibility::Private,
                name: "debug_id",
                ty: int_ty,
                default: None,
                span: sp(),
            }),
            StructMember::Field(FieldDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "id",
                ty: int_ty,
                default: None,
                span: sp(),
            }),
            StructMember::Method(test_method("check_state", bt)),
        ]);

        let e_fields = arena.alloc_slice_copy(&[
            FieldDecl {
                attributes: bt,
                visibility: Visibility::Private,
                name: "trace",
                ty: int_ty,
                default: None,
                span: sp(),
            },
            FieldDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "code",
                ty: int_ty,
                default: None,
                span: sp(),
            },
        ]);
        let variants = arena.alloc_slice_copy(&[
            EnumVariant {
                attributes: bt,
                name: "TestOnly",
                payload: EnumVariantPayload::None,
                span: sp(),
            },
            EnumVariant {
                attributes: &[],
                name: "Err",
                payload: EnumVariantPayload::Struct(e_fields),
                span: sp(),
            },
        ]);

        let trait_items = arena.alloc_slice_copy(&[
            TraitItem::AssociatedType { name: "Probe", attributes: bt, span: sp() },
            TraitItem::DefaultMethod(test_method("verify", not_bt)),
        ]);

        let items = arena.alloc_slice_copy(&[
            test_fn("only_test", bt),
            test_fn("only_app", not_bt),
            Item::Struct(StructDecl {
                attributes: &[],
                visibility: Visibility::Private,
                is_edge: false,
                name: "Item",
                lifetime_params: &[],
                generic_params: &[],
                members: s_members,
                span: sp(),
            }),
            Item::Enum(EnumDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "Kind",
                generic_params: &[],
                variants,
                span: sp(),
            }),
            Item::Trait(TraitDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "Spec",
                generic_params: &[],
                supertraits: &[],
                items: trait_items,
                span: sp(),
            }),
            Item::Impl(ImplBlock {
                attributes: &[],
                is_unsafe: false,
                tier: None,
                generic_params: &[],
                trait_path: None,
                trait_args: &[],
                target_type: int_ty,
                methods: arena.alloc_slice_copy(&[test_method("m_test", bt)]),
                span: sp(),
            }),
            Item::Extend(ExtendDecl {
                attributes: &[],
                generic_params: &[],
                target_type: int_ty,
                methods: arena.alloc_slice_copy(&[test_method("e_app", not_bt)]),
                span: sp(),
            }),
        ]);

        let mut app_prog = Program { package: None, imports, items, span: sp() };
        filter_program_build_test(&arena, &mut app_prog, false);
        assert_eq!(app_prog.imports.len(), 1);
        assert_eq!(app_prog.items.len(), 6);
        let Item::Struct(s) = app_prog.items[1] else { panic!("expected struct") };
        assert_eq!(s.members.len(), 1);
        let Item::Enum(e) = app_prog.items[2] else { panic!("expected enum") };
        assert_eq!(e.variants.len(), 1);
        let EnumVariantPayload::Struct(fs) = e.variants[0].payload else {
            panic!("expected struct variant");
        };
        assert_eq!(fs.len(), 1);
        let Item::Trait(t) = app_prog.items[3] else { panic!("expected trait") };
        assert_eq!(t.items.len(), 1);
        let Item::Impl(i) = app_prog.items[4] else { panic!("expected impl") };
        assert_eq!(i.methods.len(), 0);
        let Item::Extend(ext) = app_prog.items[5] else { panic!("expected extend") };
        assert_eq!(ext.methods.len(), 1);

        let mut test_prog = Program { package: None, imports, items, span: sp() };
        filter_program_build_test(&arena, &mut test_prog, true);
        assert_eq!(test_prog.imports.len(), 1);
        assert_eq!(test_prog.items.len(), 6);
        let Item::Struct(s) = test_prog.items[1] else { panic!("expected struct") };
        assert_eq!(s.members.len(), 3);
        let Item::Enum(e) = test_prog.items[2] else { panic!("expected enum") };
        assert_eq!(e.variants.len(), 2);
    }

    #[test]
    fn full_cfg_supports_version_compare_ne_and_empty_groups() {
        let mut ctx = CfgContext::host_default(false);
        ctx.target.os_version = Some("13.10".to_string());

        let cases = [
            (AttrArg::Bool(true), true),
            (AttrArg::Bool(false), false),
            (AttrArg::Nested { name: "all", args: &[] }, true),
            (AttrArg::Nested { name: "any", args: &[] }, false),
            (
                AttrArg::Named {
                    key: "target.os.version",
                    op: AttrOp::Gt,
                    value: AttrValue::Str("13.2"),
                },
                true,
            ),
            (
                AttrArg::Named {
                    key: "target.os.version",
                    op: AttrOp::Eq,
                    value: AttrValue::Str("13.10.0"),
                },
                true,
            ),
            (
                AttrArg::Named {
                    key: "build.profile",
                    op: AttrOp::Ne,
                    value: AttrValue::Str("release"),
                },
                true,
            ),
        ];

        for (arg, expected) in cases {
            let mut outcome = CfgOutcome { kept_module: true, ..Default::default() };
            let got = eval_predicate(&arg, sp(), &ctx, &mut outcome);
            assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn check_cfg_rejects_undeclared_keys_and_accepts_declared_custom_ints() {
        let mut ctx = CfgContext::host_default(false);

        let mut bad_outcome = CfgOutcome { kept_module: true, ..Default::default() };
        eval_predicate(&AttrArg::Ident("editor"), sp(), &ctx, &mut bad_outcome);
        assert_eq!(bad_outcome.errors.len(), 1);
        assert_eq!(bad_outcome.errors[0].code(), "CFG-003");

        ctx.schema.add_spec("level=int").unwrap();
        ctx.schema.add_spec("feature=editor").unwrap();
        ctx.enable_cfg("level=3").unwrap();
        ctx.enable_feature("editor").unwrap();

        let mut ok_outcome = CfgOutcome { kept_module: true, ..Default::default() };
        assert!(eval_predicate(
            &AttrArg::Named { key: "level", op: AttrOp::Ge, value: AttrValue::Int(2) },
            sp(),
            &ctx,
            &mut ok_outcome,
        ));
        assert!(eval_predicate(&AttrArg::Ident("feature.editor"), sp(), &ctx, &mut ok_outcome));
        assert!(ok_outcome.errors.is_empty());
    }

    #[test]
    fn target_triple_emits_warning_and_non_host_target_errors() {
        let mut ctx = CfgContext::host_default(false);
        let triple = arena_str_leak(&ctx.target.triple);
        let mut outcome = CfgOutcome { kept_module: true, ..Default::default() };
        let arg = AttrArg::Named {
            key: "target.triple",
            op: AttrOp::Eq,
            value: AttrValue::Str(triple),
        };
        assert!(eval_predicate(&arg, sp(), &ctx, &mut outcome));
        assert!(outcome.errors.is_empty());
        assert_eq!(outcome.warnings.len(), 1);
        assert_eq!(outcome.warnings[0].code(), "CFG-008");
        assert!(outcome.warnings[0].is_warning());

        let err = TargetInfo::from_host_triple("riscv64-unknown-none-elf").unwrap_err();
        assert_eq!(err.code(), "CFG-005");
        ctx.set_profile("shipping", None).unwrap();
        assert!(!ctx.build_debug_assertions);
    }

    #[test]
    fn package_cfg_drops_non_entry_and_errors_on_entry() {
        let arena = AstArena::new();
        let ctx = CfgContext::host_default(false);
        let path = arena.alloc_slice_copy(&["mod_a"]);
        let pkg = PackageDecl {
            attributes: cfg(&arena, AttrArg::Bool(false)),
            path,
            span: sp(),
        };

        let mut dep = Program { package: Some(pkg), imports: &[], items: &[], span: sp() };
        let dep_out = filter_program_with_cfg(&arena, &mut dep, &ctx, false);
        assert!(!dep_out.kept_module);
        assert!(dep_out.errors.is_empty());

        let mut entry = Program { package: Some(pkg), imports: &[], items: &[], span: sp() };
        let entry_out = filter_program_with_cfg(&arena, &mut entry, &ctx, true);
        assert!(!entry_out.kept_module);
        assert_eq!(entry_out.errors.len(), 1);
        assert_eq!(entry_out.errors[0].code(), "CFG-006");
    }

    fn arena_str_leak(s: &str) -> &'static str {
        Box::leak(s.to_string().into_boxed_str())
    }
}
