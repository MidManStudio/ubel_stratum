// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_cli.md, section "services/pipeline.rs"
// ============================================================================
// crates/cli/src/services/pipeline.rs
//! Check and run a program. Both go through `ubel_stratum_rd::modules`, which
//! reads the file and every module it summons. A program of one file gets the
//! same diagnostics as `check_source`, which the language server uses.

use std::path::Path;
use std::time::{Duration, Instant};

use ubel_stratum::{
    ast::{arena::AstArena, cfg_filter::CfgContext},
    interpreter::Interpreter,
};
use ubel_stratum_rd::modules::{
    check_project_with_ctx, compile_project_with_ctx, Checked, DiskSources, SourceProvider,
};
use ubel_stratum_rd::ProjectReport;

use crate::commands::check::DiagnosticJson;
use crate::commands::CliError;
use crate::services::file_io;

pub struct CheckOutcome {
    /// The text of the file named on the command line.
    pub source:  String,
    pub report:  ProjectReport,
    pub elapsed: Duration,
}

/// The entry file as already read, and the files beside it.
struct EntrySources {
    name:   String,
    source: String,
    disk:   DiskSources,
}

impl EntrySources {
    fn new(path: &Path, source: String) -> Self {
        EntrySources {
            name:   path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            source,
            disk:   DiskSources { root: path.parent().map(Path::to_path_buf).unwrap_or_default() },
        }
    }
}

impl SourceProvider for EntrySources {
    fn read(&self, path: &str) -> Option<String> {
        if path == self.name {
            return Some(self.source.clone());
        }
        self.disk.read(path)
    }
}

pub enum RunOutcome {
    /// The program ran to completion.
    Finished,
    /// The check failed, so the program was not run.
    Diagnostics(CheckOutcome),
    /// The program started and failed at runtime.
    RuntimeError(String),
}

pub fn check_file(path: &Path) -> Result<CheckOutcome, CliError> {
    check_file_with_cfg(path, false)
}

pub fn check_file_with_cfg(path: &Path, build_test: bool) -> Result<CheckOutcome, CliError> {
    check_file_with_ctx(path, &CfgContext::host_default(build_test))
}

pub fn check_file_with_ctx(path: &Path, ctx: &CfgContext) -> Result<CheckOutcome, CliError> {
    let source  = file_io::read_source(path)?;
    let started = Instant::now();
    let sources = EntrySources::new(path, source);
    let report  = check_project_with_ctx(&sources.name, &sources, ctx);
    Ok(CheckOutcome { source: sources.source, report, elapsed: started.elapsed() })
}

/// Lex, parse, link, and check `path` once, keeping the checked AST in `arena`.
pub fn compile_file_with_cfg<'ast>(
    arena:      &'ast AstArena,
    path:       &Path,
    build_test: bool,
) -> Result<(CheckOutcome, Option<Checked<'ast>>), CliError> {
    compile_file_with_ctx(arena, path, &CfgContext::host_default(build_test))
}

/// Lex, parse, link, and check `path` once with `ctx`, keeping the checked AST in `arena`.
pub fn compile_file_with_ctx<'ast>(
    arena: &'ast AstArena,
    path:  &Path,
    ctx:   &CfgContext,
) -> Result<(CheckOutcome, Option<Checked<'ast>>), CliError> {
    let source = file_io::read_source(path)?;
    let started = Instant::now();
    let sources = EntrySources::new(path, source);
    let project = compile_project_with_ctx(arena, &sources.name, &sources, ctx);
    let outcome = CheckOutcome {
        source:  sources.source,
        report:  project.report,
        elapsed: started.elapsed(),
    };
    Ok((outcome, project.checked))
}

pub fn run_file(path: &Path) -> Result<RunOutcome, CliError> {
    run_file_with_opts(path, None, None)
}

/// Like `run_file`, with a worker thread count for programs that spawn tasks. `None` leaves the
/// number to the runtime (logical cores minus one, at least one).
pub fn run_file_with(path: &Path, workers: Option<usize>) -> Result<RunOutcome, CliError> {
    run_file_with_opts(path, workers, None)
}

/// Single-pass check and execute with optional worker count and interpreter step cap.
pub fn run_file_with_opts(
    path:      &Path,
    workers:   Option<usize>,
    max_steps: Option<u64>,
) -> Result<RunOutcome, CliError> {
    run_file_with_ctx(path, workers, max_steps, &CfgContext::host_default(false))
}

/// Single-pass check and execute with explicit `CfgContext`.
pub fn run_file_with_ctx(
    path:      &Path,
    workers:   Option<usize>,
    max_steps: Option<u64>,
    ctx:       &CfgContext,
) -> Result<RunOutcome, CliError> {
    let arena = AstArena::new();
    let (outcome, checked) = compile_file_with_ctx(&arena, path, ctx)?;
    if !outcome.report.is_clean() {
        return Ok(RunOutcome::Diagnostics(outcome));
    }
    if !outcome.report.warnings.is_empty() {
        eprint!("{}", outcome.report.render_warnings());
    }

    let checked = checked
        .ok_or_else(|| CliError::Internal("checked program missing after clean check".into()))?;
    let (program, sema_ctx) = (checked.program, checked.sema);

    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(sema_ctx.int_literal_types);
    interp.set_trait_call_sites(sema_ctx.trait_call_sites);
    if let Some(n) = workers {
        interp.set_worker_count(n);
    }
    interp.set_step_limit(max_steps);
    match interp.run_program(&program) {
        Ok(()) => Ok(RunOutcome::Finished),
        Err(e) => Ok(RunOutcome::RuntimeError(format!("{e}"))),
    }
}

pub fn to_json(report: &ProjectReport) -> Vec<DiagnosticJson> {
    diags_to_json(report, &report.diagnostics)
}

pub fn warnings_to_json(report: &ProjectReport) -> Vec<DiagnosticJson> {
    diags_to_json(report, &report.warnings)
}

fn diags_to_json(
    report: &ProjectReport,
    list: &[ubel_stratum::error_management::Diagnostic],
) -> Vec<DiagnosticJson> {
    list.iter().map(|d| DiagnosticJson {
        file:       report.file_of(d).map(str::to_string),
        code:       d.code,
        message:    d.message.clone(),
        line:       d.primary_span.line,
        column:     d.primary_span.column,
        suggestion: d.suggestion.clone(),
    }).collect()
}
