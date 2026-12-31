// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_cli.md, section "commands/debug_ast.rs"
// ============================================================================
// crates/cli/src/commands/debug_ast.rs
//! `ubel debug-ast <file>`.

use std::path::PathBuf;

use clap::Args;
use serde::Serialize;
use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::common::{TierAnnotation, Visibility};
use ubel_stratum::ast::root::{Import, ImportItems, ImportKind, Item};

use crate::commands::cfg_args::CfgArgs;
use crate::commands::{check, handle_error, GlobalOpts, EXIT_OK, EXIT_USAGE};
use crate::output::{json_output, printer};
use crate::services::pipeline;

#[derive(Args)]
pub struct DebugAstArgs {
    /// Path to the .ubl file
    pub file: PathBuf,
    #[command(flatten)]
    pub cfg: CfgArgs,
}

#[derive(Serialize)]
struct ImportJson {
    line:       usize,
    column:     usize,
    visibility: &'static str,
    text:       String,
}

#[derive(Serialize)]
struct AstItemJson {
    line:       usize,
    column:     usize,
    kind:       &'static str,
    name:       String,
    visibility: Option<&'static str>,
    tier:       Option<&'static str>,
    detail:     String,
}

#[derive(Serialize)]
struct AstOutput {
    file:       String,
    package:    Option<String>,
    imports:    Vec<ImportJson>,
    items:      Vec<AstItemJson>,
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

fn format_import(imp: &Import<'_>) -> String {
    let prefix = if matches!(imp.visibility, Visibility::Public) {
        "pub "
    } else {
        ""
    };
    match imp.kind {
        ImportKind::Summon { path, alias } => {
            let joined = path.join(".");
            match alias {
                Some(a) => format!("{prefix}summon {joined} as {a}"),
                None    => format!("{prefix}summon {joined}"),
            }
        }
        ImportKind::FromSummon { module_path, items } => {
            let joined = module_path.join(".");
            let rendered = match items {
                ImportItems::Single(it) => match it.alias {
                    Some(a) => format!("{} as {a}", it.name),
                    None    => it.name.to_string(),
                },
                ImportItems::List(list) => {
                    let parts: Vec<String> = list
                        .iter()
                        .map(|it| match it.alias {
                            Some(a) => format!("{} as {a}", it.name),
                            None    => it.name.to_string(),
                        })
                        .collect();
                    format!("[{}]", parts.join(", "))
                }
            };
            format!("{prefix}from {joined} summon {rendered}")
        }
    }
}

fn describe_item(item: &Item<'_>) -> AstItemJson {
    let span = item.span();
    match item {
        Item::Function(f) => {
            let async_note = if f.is_async { ", async" } else { "" };
            AstItemJson {
                line:       span.line,
                column:     span.column,
                kind:       "fn",
                name:       f.name.to_string(),
                visibility: Some(vis_str(f.visibility)),
                tier:       Some(tier_str(f.tier)),
                detail:     format!("{} param(s){async_note}", f.params.len()),
            }
        }
        Item::Struct(s) => {
            let edge_note = if s.is_edge { ", edge" } else { "" };
            AstItemJson {
                line:       span.line,
                column:     span.column,
                kind:       "struct",
                name:       s.name.to_string(),
                visibility: Some(vis_str(s.visibility)),
                tier:       None,
                detail:     format!("{} member(s){edge_note}", s.members.len()),
            }
        }
        Item::Enum(e) => AstItemJson {
            line:       span.line,
            column:     span.column,
            kind:       "enum",
            name:       e.name.to_string(),
            visibility: Some(vis_str(e.visibility)),
            tier:       None,
            detail:     format!("{} variant(s)", e.variants.len()),
        },
        Item::Trait(t) => AstItemJson {
            line:       span.line,
            column:     span.column,
            kind:       "trait",
            name:       t.name.to_string(),
            visibility: Some(vis_str(t.visibility)),
            tier:       None,
            detail:     format!("{} item(s)", t.items.len()),
        },
        Item::Impl(i) => {
            let name = match i.trait_path {
                Some(path) => format!("{} for {:?}", path.join("."), i.target_type.kind),
                None       => format!("{:?}", i.target_type.kind),
            };
            let unsafe_note = if i.is_unsafe { ", unsafe" } else { "" };
            AstItemJson {
                line:       span.line,
                column:     span.column,
                kind:       "impl",
                name,
                visibility: None,
                tier:       i.tier.map(tier_str),
                detail:     format!("{} method(s){unsafe_note}", i.methods.len()),
            }
        }
        Item::Extend(e) => AstItemJson {
            line:       span.line,
            column:     span.column,
            kind:       "extend",
            name:       format!("{:?}", e.target_type.kind),
            visibility: None,
            tier:       None,
            detail:     format!("{} method(s)", e.methods.len()),
        },
        Item::Const(c) => AstItemJson {
            line:       span.line,
            column:     span.column,
            kind:       "const",
            name:       c.name.to_string(),
            visibility: Some(vis_str(c.visibility)),
            tier:       None,
            detail:     String::new(),
        },
        Item::Static(s) => AstItemJson {
            line:       span.line,
            column:     span.column,
            kind:       "static",
            name:       s.name.to_string(),
            visibility: Some(vis_str(s.visibility)),
            tier:       None,
            detail:     String::new(),
        },
        Item::TypeAlias(a) => AstItemJson {
            line:       span.line,
            column:     span.column,
            kind:       "type",
            name:       a.name.to_string(),
            visibility: Some(vis_str(a.visibility)),
            tier:       None,
            detail:     String::new(),
        },
    }
}

pub fn run(args: DebugAstArgs, global: &GlobalOpts) -> i32 {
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

    let program = checked.program;
    let package = program.package.map(|p| p.path.join("."));
    let imports: Vec<ImportJson> = program
        .imports
        .iter()
        .map(|imp| ImportJson {
            line:       imp.span.line,
            column:     imp.span.column,
            visibility: vis_str(imp.visibility),
            text:       format_import(imp),
        })
        .collect();
    let items: Vec<AstItemJson> = program.items.iter().map(describe_item).collect();

    if global.json {
        json_output::print_result(AstOutput {
            file,
            package,
            imports,
            items,
            elapsed_ms: outcome.elapsed.as_secs_f64() * 1000.0,
        });
        return EXIT_OK;
    }

    if let Some(pkg) = &package {
        println!("package {pkg}");
    }
    for imp in &imports {
        println!("[{}:{}] {}", imp.line, imp.column, imp.text);
    }
    for item in &items {
        let mut tags = Vec::new();
        if let Some(v) = item.visibility {
            if v == "pub" {
                tags.push("pub".to_string());
            }
        }
        if let Some(t) = item.tier {
            tags.push(format!("tier={t}"));
        }
        if !item.detail.is_empty() {
            tags.push(item.detail.clone());
        }
        if tags.is_empty() {
            println!("[{}:{}] {} {}", item.line, item.column, item.kind, item.name);
        } else {
            println!(
                "[{}:{}] {} {} ({})",
                item.line,
                item.column,
                item.kind,
                item.name,
                tags.join(", ")
            );
        }
    }
    if global.verbose {
        printer::kv("imports", &imports.len().to_string());
        printer::kv("items", &items.len().to_string());
        printer::duration(outcome.elapsed);
    }
    EXIT_OK
}
