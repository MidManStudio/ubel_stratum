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

use ubel_stratum::{ast::arena::AstArena, interpreter::Interpreter};
use ubel_stratum_rd::modules::{
    check_project_with_cfg, compile_project, DiskSources, SourceProvider,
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
pub(crate) struct EntrySources {
    pub(crate) name:   String,
    source:            String,
    disk:              DiskSources,
}

impl EntrySources {
    pub(crate) fn new(path: &Path, source: String) -> Self {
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
    let source  = file_io::read_source(path)?;
    let started = Instant::now();
    let sources = EntrySources::new(path, source);
    let report  = check_project_with_cfg(&sources.name, &sources, build_test);
    Ok(CheckOutcome { source: sources.source, report, elapsed: started.elapsed() })
}

pub fn run_file(path: &Path) -> Result<RunOutcome, CliError> {
    run_file_with(path, None)
}

/// Like `run_file`, with a worker thread count for programs that spawn tasks. `None` leaves the
/// number to the runtime (logical cores minus one, at least one).
pub fn run_file_with(path: &Path, workers: Option<usize>) -> Result<RunOutcome, CliError> {
    let outcome = check_file(path)?;
    if !outcome.report.is_clean() {
        return Ok(RunOutcome::Diagnostics(outcome));
    }

    // The check already proved the program sound, so this cannot fail on it;
    // it runs again only because the AST borrows an arena that the check owned
    // and dropped. Sema resolved the width of every unsuffixed integer literal
    // and the receivers of trait calls, which the interpreter needs.
    let sources = EntrySources::new(path, outcome.source);
    let arena = AstArena::new();
    let checked = compile_project(&arena, &sources.name, &sources)
        .checked
        .ok_or_else(|| CliError::Internal("the program changed after it was checked".into()))?;
    let (program, sema_ctx) = (checked.program, checked.sema);

    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(sema_ctx.int_literal_types);
    interp.set_trait_call_sites(sema_ctx.trait_call_sites);
    if let Some(n) = workers {
        interp.set_worker_count(n);
    }
    match interp.run_program(&program) {
        Ok(())  => Ok(RunOutcome::Finished),
        Err(e)  => Ok(RunOutcome::RuntimeError(format!("{e}"))),
    }
}

pub fn to_json(report: &ProjectReport) -> Vec<DiagnosticJson> {
    report.diagnostics.iter().map(|d| DiagnosticJson {
        file:       report.file_of(d).map(str::to_string),
        code:       d.code,
        message:    d.message.clone(),
        line:       d.primary_span.line,
        column:     d.primary_span.column,
        suggestion: d.suggestion.clone(),
    }).collect()
}
