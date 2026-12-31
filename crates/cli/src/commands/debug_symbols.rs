// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_cli.md, section "commands/debug_symbols.rs"
// ============================================================================
// crates/cli/src/commands/debug_symbols.rs
//! `ubel debug-symbols <file>`.

use std::path::PathBuf;

use clap::Args;
use serde::Serialize;
use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::common::{TierAnnotation, Visibility};
use ubel_stratum::sema::symbol_table::DefKind;

use crate::commands::cfg_args::CfgArgs;
use crate::commands::{check, handle_error, GlobalOpts, EXIT_OK, EXIT_USAGE};
use crate::output::{json_output, printer};
use crate::services::pipeline;

#[derive(Args)]
pub struct DebugSymbolsArgs {
    /// Path to the .ubl file
    pub file: PathBuf,
    #[command(flatten)]
    pub cfg: CfgArgs,
}

#[derive(Serialize)]
struct SymbolJson {
    id:         usize,
    name:       String,
    kind:       &'static str,
    ty:         Option<String>,
    visibility: &'static str,
    tier:       Option<&'static str>,
    line:       usize,
    column:     usize,
}

#[derive(Serialize)]
struct SymbolsOutput {
    file:       String,
    symbols:    Vec<SymbolJson>,
    elapsed_ms: f64,
}

fn vis_str(v: Visibility) -> &'static str {
    match v {
        Visibility::Public  => "pub",
        Visibility::Private => "private",
    }
}

fn tier_str(t: TierAnnotation) -> &'static str {
    match t {
        TierAnnotation::High => "high",
        TierAnnotation::Mid  => "mid",
        TierAnnotation::Low  => "low",
    }
}

fn def_kind_info(kind: &DefKind) -> (&'static str, Option<&'static str>) {
    match kind {
        DefKind::BuiltinType          => ("builtin_type", None),
        DefKind::Function { tier, .. } => ("fn", Some(tier_str(*tier))),
        DefKind::Struct { .. }        => ("struct", None),
        DefKind::Enum                 => ("enum", None),
        DefKind::Trait                => ("trait", None),
        DefKind::TypeAlias            => ("type", None),
        DefKind::Field { .. }         => ("field", None),
        DefKind::Variant { .. }       => ("variant", None),
        DefKind::Method { tier, .. }  => ("method", Some(tier_str(*tier))),
        DefKind::Param { .. }         => ("param", None),
        DefKind::Local { .. }         => ("local", None),
        DefKind::Const                => ("const", None),
        DefKind::Static               => ("static", None),
        DefKind::TypeParam { .. }     => ("type_param", None),
        DefKind::LifetimeParam { .. } => ("lifetime_param", None),
        DefKind::Import { .. }        => ("import", None),
        DefKind::Builtin              => ("builtin", None),
    }
}

pub fn run(args: DebugSymbolsArgs, global: &GlobalOpts) -> i32 {
    let file = args.file.display().to_string();
    let arena = AstArena::new();
    let ctx = match args.cfg.build_context(false) {
        Ok(ctx) => ctx,
        Err(err) => {
            printer::error(&format!("{err}"));
            return EXIT_USAGE;
        }
    };
    let (outcome, checked) = match pipeline::compile_file_with_ctx(&arena, &args.file, &ctx) {
        Ok(res) => res,
        Err(e)  => return handle_error(&e),
    };
    if !outcome.report.is_clean() {
        return check::report(&file, &outcome, global);
    }
    if !global.json && !outcome.report.warnings.is_empty() {
        eprint!("{}", outcome.report.render_warnings());
    }
    let Some(checked) = checked else {
        return check::report(&file, &outcome, global);
    };

    let sema = checked.sema;
    let symbols: Vec<SymbolJson> = sema
        .symbols
        .iter()
        .map(|def| {
            let (kind, tier) = def_kind_info(&def.kind);
            let ty = sema
                .def_types
                .get(&def.id)
                .map(|&tid| sema.types.get(tid).display(&sema.types, &sema.symbols));
            SymbolJson {
                id:         def.id.0,
                name:       def.name.clone(),
                kind,
                ty,
                visibility: vis_str(def.visibility),
                tier,
                line:       def.defined_at.line,
                column:     def.defined_at.column,
            }
        })
        .collect();

    if global.json {
        json_output::print_result(SymbolsOutput {
            file,
            symbols,
            elapsed_ms: outcome.elapsed.as_secs_f64() * 1000.0,
        });
        return EXIT_OK;
    }

    for sym in &symbols {
        let ty_text = sym.ty.as_deref().unwrap_or("-");
        println!(
            "#{} [{}:{}] {} {} : {}",
            sym.id, sym.line, sym.column, sym.kind, sym.name, ty_text
        );
    }
    if global.verbose {
        printer::kv("symbols", &symbols.len().to_string());
        printer::duration(outcome.elapsed);
    }
    EXIT_OK
}
