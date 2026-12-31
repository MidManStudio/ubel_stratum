// crates/cli/src/commands/cfg_args.rs
//! Shared `@cfg` / `--check-cfg` CLI flags used by every compiler subcommand.

use clap::Args;
use ubel_stratum::ast::cfg_filter::{CfgContext, TargetInfo};
use ubel_stratum::error_management::errors::CfgError;

/// Shared conditional-compilation flags flattened into `check`, `run`, `build`,
/// `test`, `bench`, `debug-ast`, and `debug-symbols`.
#[derive(Args, Clone, Debug, Default)]
pub struct CfgArgs {
    /// Build profile name for `@cfg(build.profile = ...)` (default: debug)
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,

    /// Override `build.debug_assertions` (`true` or `false`; default: true for `debug`)
    #[arg(long = "debug-assertions", value_name = "BOOL", value_parser = ["true", "false"])]
    pub debug_assertions: Option<String>,

    /// Panic strategy for `@cfg(build.panic = ...)` (`abort` or `unwind`; default: abort)
    #[arg(long = "panic", value_name = "STRATEGY")]
    pub panic_strategy: Option<String>,

    /// Target triple for `@cfg(target.*)` (host target only until cross-compilation lands)
    #[arg(long, value_name = "TRIPLE")]
    pub target: Option<String>,

    /// CPU model selection for `@cfg(target.cpu.model = ...)` (`baseline`, `native`, or model)
    #[arg(long, value_name = "MODEL")]
    pub cpu: Option<String>,

    /// Declare an allowed custom cfg key or feature (e.g. `flag`, `mode=a,b`, `level=int`, `feature=x,y`)
    #[arg(long = "check-cfg", value_name = "SPEC")]
    pub check_cfg: Vec<String>,

    /// Enable one feature (repeatable; must be declared with `--check-cfg`)
    #[arg(long = "feature", value_name = "NAME")]
    pub feature: Vec<String>,

    /// Enable comma-separated features (repeatable; each must be declared with `--check-cfg`)
    #[arg(long = "features", value_name = "LIST")]
    pub features: Vec<String>,

    /// Activate a custom cfg key or `key=value` (repeatable; must be declared with `--check-cfg`)
    #[arg(long = "cfg", value_name = "SPEC")]
    pub cfg: Vec<String>,
}

impl CfgArgs {
    /// Build a validated [`CfgContext`] for the given `build_test` mode.
    pub fn build_context(&self, build_test: bool) -> Result<CfgContext, CfgError> {
        let mut ctx = CfgContext::host_default(build_test);

        if let Some(target) = &self.target {
            ctx.target = TargetInfo::from_host_triple(target)?;
        }
        if let Some(cpu) = &self.cpu {
            ctx.target = ctx.target.with_cpu_selection(cpu)?;
        }
        let da_override = self.debug_assertions.as_deref().map(|v| v == "true");
        if let Some(profile) = &self.profile {
            ctx.set_profile(profile, da_override)?;
        } else if let Some(da) = da_override {
            ctx.build_debug_assertions = da;
        }
        if let Some(panic) = &self.panic_strategy {
            ctx.set_panic(panic)?;
        }

        for spec in &self.check_cfg {
            ctx.schema.add_spec(spec)?;
        }
        for name in &self.feature {
            ctx.enable_feature(name)?;
        }
        for list in &self.features {
            for part in list.split(',') {
                let name = part.trim();
                if !name.is_empty() {
                    ctx.enable_feature(name)?;
                }
            }
        }
        for spec in &self.cfg {
            ctx.enable_cfg(spec)?;
        }

        Ok(ctx)
    }
}
