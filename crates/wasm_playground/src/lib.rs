// crates/wasm_playground/src/lib.rs
//! wasm-bindgen entry point exposing the multi-file Ubel Stratum pipeline
//! (lex -> parse -> cfg -> link -> sema -> interpret) to `web/playground`.
//!
//! Replaces the single-file `run_pipeline(source)` API with
//! `run_project(files_json, entry)`.

use serde::{Deserialize, Serialize};
use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::cfg_filter::CfgContext;
use ubel_stratum::ast::root::Item;
use ubel_stratum::error_management::{Diagnostic, Severity};
use ubel_stratum_rd::check::Stage as RdStage;
use ubel_stratum_rd::modules::{compile_project_with_ctx, MemorySources, SourceMap};
use wasm_bindgen::prelude::*;

#[derive(Deserialize)]
struct FileInput {
    path: String,
    content: String,
}

/// JSON mirror of `ubel_stratum::error_management::Diagnostic`, with
/// file-local span offsets and file path attribution for multi-file projects.
#[derive(Serialize)]
struct DiagnosticDto {
    code: String,
    severity: &'static str,
    file: Option<String>,
    message: String,
    line: usize,
    column: usize,
    start: usize,
    end: usize,
    label: Option<String>,
    suggestion: Option<String>,
}

impl DiagnosticDto {
    fn from_diag(d: &Diagnostic, map: &SourceMap) -> Self {
        let src_file = map.file_of(d.primary_span);
        let base = src_file.map_or(0, |f| f.base);
        let file = src_file.map(|f| f.path.clone());
        let severity = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        DiagnosticDto {
            code: d.code.to_string(),
            severity,
            file,
            message: d.message.clone(),
            line: d.primary_span.line,
            column: d.primary_span.column,
            start: d.primary_span.start.saturating_sub(base),
            end: d.primary_span.end.saturating_sub(base),
            label: d.primary_label.clone(),
            suggestion: d.suggestion.clone(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Lex,
    Parse,
    Sema,
    Interpret,
}

/// Result JSON returned by `run_project`.
#[derive(Serialize)]
struct ProjectResult {
    stage: Stage,
    ok: bool,
    entry: String,
    files_loaded: Vec<String>,
    item_count: Option<usize>,
    ran_main: bool,
    diagnostics: Vec<DiagnosticDto>,
    warnings: Vec<DiagnosticDto>,
    cfg_errors: Vec<DiagnosticDto>,
    diagnostics_text: String,
    warnings_text: String,
    program_output: Option<String>,
    runtime_error: Option<String>,
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    trimmed
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn error_result(stage: Stage, entry: String, message: String) -> String {
    let dto = DiagnosticDto {
        code: "PLAY-001".to_string(),
        severity: "error",
        file: Some(entry.clone()),
        message: message.clone(),
        line: 1,
        column: 1,
        start: 0,
        end: 0,
        label: None,
        suggestion: None,
    };
    let result = ProjectResult {
        stage,
        ok: false,
        entry,
        files_loaded: Vec::new(),
        item_count: None,
        ran_main: false,
        diagnostics: vec![dto],
        warnings: Vec::new(),
        cfg_errors: Vec::new(),
        diagnostics_text: message,
        warnings_text: String::new(),
        program_output: None,
        runtime_error: None,
    };
    serde_json::to_string(&result).unwrap_or_else(|e| {
        format!(r#"{{"stage":"parse","ok":false,"entry":"","files_loaded":[],"ran_main":false,"diagnostics":[],"warnings":[],"cfg_errors":[],"diagnostics_text":"internal error: {e}","warnings_text":"","program_output":null,"runtime_error":null}}"#)
    })
}

fn has_main_function(items: &[Item<'_>]) -> bool {
    items.iter().any(|item| matches!(item, Item::Function(f) if f.name == "main"))
}

/// Runs a multi-file Ubel Stratum project through tokenize -> parse -> cfg ->
/// link -> sema -> interpret and returns a JSON-encoded `ProjectResult`.
#[wasm_bindgen]
pub fn run_project(files_json: &str, entry: &str) -> String {
    let entry_path = normalize_path(entry);
    if entry_path.is_empty() {
        return error_result(
            Stage::Parse,
            String::new(),
            "entry file path cannot be empty".to_string(),
        );
    }

    let inputs: Vec<FileInput> = match serde_json::from_str(files_json) {
        Ok(list) => list,
        Err(e) => {
            return error_result(
                Stage::Parse,
                entry_path,
                format!("invalid files JSON payload: {e}"),
            );
        }
    };

    if inputs.is_empty() {
        return error_result(
            Stage::Parse,
            entry_path,
            "project contains no source files".to_string(),
        );
    }

    let mut sources = MemorySources::default();
    for file in inputs {
        let p = normalize_path(&file.path);
        if !p.is_empty() {
            sources.files.insert(p, file.content);
        }
    }

    let arena = AstArena::new();
    let cfg_ctx = CfgContext::host_default(false);
    let project = compile_project_with_ctx(&arena, &entry_path, &sources, &cfg_ctx);

    let files_loaded: Vec<String> = project
        .report
        .map
        .files()
        .iter()
        .map(|f| f.path.clone())
        .collect();

    let diagnostics: Vec<DiagnosticDto> = project
        .report
        .diagnostics
        .iter()
        .map(|d| DiagnosticDto::from_diag(d, &project.report.map))
        .collect();
    let warnings: Vec<DiagnosticDto> = project
        .report
        .warnings
        .iter()
        .map(|d| DiagnosticDto::from_diag(d, &project.report.map))
        .collect();
    let cfg_errors: Vec<DiagnosticDto> = project
        .report
        .diagnostics
        .iter()
        .filter(|d| d.code.starts_with("CFG-"))
        .map(|d| DiagnosticDto::from_diag(d, &project.report.map))
        .collect();

    let diagnostics_text = project.report.render();
    let warnings_text = project.report.render_warnings();

    if !project.report.is_clean() {
        let stage = match project.report.stage {
            RdStage::Lex => Stage::Lex,
            RdStage::Parse => Stage::Parse,
            RdStage::Sema | RdStage::Clean => Stage::Sema,
        };
        let result = ProjectResult {
            stage,
            ok: false,
            entry: entry_path,
            files_loaded,
            item_count: None,
            ran_main: false,
            diagnostics,
            warnings,
            cfg_errors,
            diagnostics_text,
            warnings_text,
            program_output: None,
            runtime_error: None,
        };
        return serde_json::to_string(&result).unwrap_or_else(|e| {
            error_result(Stage::Sema, String::new(), format!("failed to serialize result: {e}"))
        });
    }

    let Some(checked) = project.checked else {
        return error_result(
            Stage::Sema,
            entry_path,
            "internal error: clean report produced no checked program".to_string(),
        );
    };

    let item_count = Some(checked.program.items.len());
    if !has_main_function(checked.program.items) {
        let result = ProjectResult {
            stage: Stage::Interpret,
            ok: true,
            entry: entry_path,
            files_loaded,
            item_count,
            ran_main: false,
            diagnostics,
            warnings,
            cfg_errors,
            diagnostics_text,
            warnings_text,
            program_output: None,
            runtime_error: None,
        };
        return serde_json::to_string(&result).unwrap_or_else(|e| {
            error_result(Stage::Interpret, String::new(), format!("failed to serialize result: {e}"))
        });
    }

    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = ubel_stratum::interpreter::Interpreter::new(&arena);
    interp.set_int_literal_types(checked.sema.int_literal_types);
    interp.set_trait_call_sites(checked.sema.trait_call_sites);
    let run_result = interp.run_program(&checked.program);
    let output = ubel_stratum::builtins::global::io::take_captured_output();

    let (ok, runtime_error) = match run_result {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e)),
    };

    let result = ProjectResult {
        stage: Stage::Interpret,
        ok,
        entry: entry_path,
        files_loaded,
        item_count,
        ran_main: true,
        diagnostics,
        warnings,
        cfg_errors,
        diagnostics_text,
        warnings_text,
        program_output: Some(output),
        runtime_error,
    };
    serde_json::to_string(&result).unwrap_or_else(|e| {
        error_result(Stage::Interpret, String::new(), format!("failed to serialize result: {e}"))
    })
}

/// Installs `console_error_panic_hook` once on page load.
#[wasm_bindgen]
pub fn init_panic_hook() {
    console_error_panic_hook::set_once();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_json(files: &[(&str, &str)]) -> String {
        let arr: Vec<serde_json::Value> = files
            .iter()
            .map(|(p, c)| serde_json::json!({ "path": p, "content": c }))
            .collect();
        serde_json::to_string(&arr).unwrap()
    }

    #[test]
    fn runs_multi_file_project_with_struct_defaults() {
        let vec2 = r#"
package math.vec2

pub struct Vec2 {
    pub x: int = 10
    pub y: int = 32
}
"#;
        let main = r#"
from math.vec2 summon [Vec2]

fn main() void {
    let v = Vec2 {}
    println(v.x + v.y)
}
"#;
        let raw = run_project(&to_json(&[("main.ubl", main), ("math/vec2.ubl", vec2)]), "main.ubl");
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["ran_main"], true);
        assert_eq!(v["program_output"].as_str().unwrap().trim(), "42");
        assert_eq!(v["files_loaded"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn reports_file_path_and_severity_for_module_errors() {
        let bad_mod = r#"
package math.bad

pub fn broken() int {
    return "not an int"
}
"#;
        let main = r#"
from math.bad summon broken

fn main() void {
    println(broken())
}
"#;
        let raw = run_project(&to_json(&[("main.ubl", main), ("math/bad.ubl", bad_mod)]), "main.ubl");
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["ok"], false);
        let diags = v["diagnostics"].as_array().unwrap();
        assert!(!diags.is_empty());
        assert_eq!(diags[0]["file"], "math/bad.ubl");
        assert_eq!(diags[0]["severity"], "error");
    }

    #[test]
    fn exposes_cfg_errors_and_warnings() {
        let src_err = r#"
@cfg(unknown_undeclared_flag)
fn skipped() void {}

fn main() void {}
"#;
        let raw_err = run_project(&to_json(&[("main.ubl", src_err)]), "main.ubl");
        let v_err: serde_json::Value = serde_json::from_str(&raw_err).unwrap();
        assert_eq!(v_err["ok"], false);
        assert!(!v_err["cfg_errors"].as_array().unwrap().is_empty());
        assert_eq!(v_err["cfg_errors"][0]["code"], "CFG-003");

        let src_warn = r#"
@cfg(target.triple = "nope-none-none")
fn skipped() void {}

fn main() void {}
"#;
        let raw_warn = run_project(&to_json(&[("main.ubl", src_warn)]), "main.ubl");
        let v_warn: serde_json::Value = serde_json::from_str(&raw_warn).unwrap();
        assert_eq!(v_warn["ok"], true);
        let warns = v_warn["warnings"].as_array().unwrap();
        assert!(warns.iter().any(|w| w["code"] == "CFG-008" && w["severity"] == "warning"));
    }

    #[test]
    fn handles_malformed_json_and_missing_entry() {
        let bad = run_project("{not json", "main.ubl");
        let vb: serde_json::Value = serde_json::from_str(&bad).unwrap();
        assert_eq!(vb["ok"], false);

        let miss = run_project(&to_json(&[("other.ubl", "fn main() void {}")]), "main.ubl");
        let vm: serde_json::Value = serde_json::from_str(&miss).unwrap();
        assert_eq!(vm["ok"], false);
    }
}
