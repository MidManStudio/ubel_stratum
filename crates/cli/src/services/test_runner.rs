// crates/cli/src/services/test_runner.rs
//! Isolated `@test` runner backing `ubel test`.
//!
//! Each non-ignored test constructs a fresh `Interpreter` (Q6 A), injects
//! sema's `int_literal_types` and `trait_call_sites`, prepares the program
//! without calling `main`, and executes only the target `@test` function
//! (awaiting it when `async`, using `--workers` when the program spawns).

use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::root::Item;
use ubel_stratum::interpreter::Interpreter;

use crate::commands::CliError;
use crate::services::pipeline::{self, CheckOutcome};

#[derive(Debug, Clone, Default)]
pub struct TestFilter {
    pub filter: Option<String>,
    pub exact:  Option<String>,
}

impl TestFilter {
    pub fn matches(&self, name: &str) -> bool {
        if let Some(exact) = &self.exact {
            if name != exact {
                return false;
            }
        }
        if let Some(sub) = &self.filter {
            if !name.contains(sub.as_str()) {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TestStatus {
    Passed,
    Failed,
    Ignored,
}

impl TestStatus {
    pub fn as_label(self) -> &'static str {
        match self {
            TestStatus::Passed  => "ok",
            TestStatus::Failed  => "FAILED",
            TestStatus::Ignored => "ignored",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TestCaseReport {
    pub name:        String,
    pub file:        String,
    pub result:      TestStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message:     Option<String>,
    pub duration_ms: f64,
}

pub enum TestFileOutcome {
    Diagnostics(CheckOutcome),
    Done {
        tests:    Vec<TestCaseReport>,
        warnings: Vec<String>,
    },
}

pub fn run_test_file(
    path:      &Path,
    filter:    &TestFilter,
    list_only: bool,
    workers:   Option<usize>,
) -> Result<TestFileOutcome, CliError> {
    run_test_file_with(path, filter, list_only, workers, None)
}

pub fn run_test_file_with(
    path:      &Path,
    filter:    &TestFilter,
    list_only: bool,
    workers:   Option<usize>,
    max_steps: Option<u64>,
) -> Result<TestFileOutcome, CliError> {
    let ctx = ubel_stratum::ast::cfg_filter::CfgContext::host_default(true);
    run_test_file_with_ctx(path, filter, list_only, workers, max_steps, &ctx)
}

pub fn run_test_file_with_ctx(
    path:      &Path,
    filter:    &TestFilter,
    list_only: bool,
    workers:   Option<usize>,
    max_steps: Option<u64>,
    ctx:       &ubel_stratum::ast::cfg_filter::CfgContext,
) -> Result<TestFileOutcome, CliError> {
    let file_display = path.display().to_string();
    let arena = AstArena::new();
    let (outcome, checked) = pipeline::compile_file_with_ctx(&arena, path, ctx)?;
    if !outcome.report.is_clean() {
        return Ok(TestFileOutcome::Diagnostics(outcome));
    }

    let checked = checked
        .ok_or_else(|| CliError::Internal("checked program missing after clean check".into()))?;
    let (program, sema_ctx) = (checked.program, checked.sema);

    let mut warnings = Vec::new();
    for w in &outcome.report.warnings {
        warnings.push(format!("warning[{}]: {}", w.code, w.message));
    }
    if program.items.iter().any(|item| matches!(item, Item::Function(f) if f.name == "main")) {
        warnings.push(format!(
            "warning: `{file_display}` defines `main`, which `ubel test` ignores"
        ));
    }

    let selected: Vec<_> = sema_ctx.test_fns.iter()
        .filter(|meta| filter.matches(&meta.name))
        .collect();

    if list_only {
        let tests = selected.into_iter().map(|meta| TestCaseReport {
            name:        meta.name.clone(),
            file:        file_display.clone(),
            result:      if meta.ignore { TestStatus::Ignored } else { TestStatus::Passed },
            message:     None,
            duration_ms: 0.0,
        }).collect();
        return Ok(TestFileOutcome::Done { tests, warnings });
    }

    let mut tests = Vec::with_capacity(selected.len());
    for meta in selected {
        if meta.ignore {
            tests.push(TestCaseReport {
                name:        meta.name.clone(),
                file:        file_display.clone(),
                result:      TestStatus::Ignored,
                message:     None,
                duration_ms: 0.0,
            });
            continue;
        }

        let started = Instant::now();
        let mut interp = Interpreter::new(&arena);
        interp.set_int_literal_types(sema_ctx.int_literal_types.clone());
        interp.set_trait_call_sites(sema_ctx.trait_call_sites.clone());
        if let Some(n) = workers {
            interp.set_worker_count(n);
        }
        interp.set_step_limit(max_steps);

        let (result, message) = match interp.prepare_program(&program) {
            Err(init_err) => (TestStatus::Failed, Some(init_err)),
            Ok(()) => {
                let run_res = interp.run_prepared_entry(&program, &meta.name);
                classify_outcome(run_res, meta.should_panic)
            }
        };
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;

        tests.push(TestCaseReport {
            name: meta.name.clone(),
            file: file_display.clone(),
            result,
            message,
            duration_ms,
        });
    }

    Ok(TestFileOutcome::Done { tests, warnings })
}

pub fn classify_outcome(res: Result<(), String>, should_panic: bool) -> (TestStatus, Option<String>) {
    match (res, should_panic) {
        (Ok(()), false)    => (TestStatus::Passed, None),
        (Err(msg), false)  => (TestStatus::Failed, Some(msg)),
        (Err(_), true)     => (TestStatus::Passed, None),
        (Ok(()), true)     => (
            TestStatus::Failed,
            Some("expected panic, but test returned normally".to_string()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_matches_substring_and_exact() {
        let none = TestFilter::default();
        assert!(none.matches("parses_empty"));

        let sub = TestFilter { filter: Some("empty".into()), exact: None };
        assert!(sub.matches("parses_empty"));
        assert!(!sub.matches("parses_full"));

        let exact = TestFilter { filter: None, exact: Some("parses_empty".into()) };
        assert!(exact.matches("parses_empty"));
        assert!(!exact.matches("parses_empty_extra"));

        let both = TestFilter { filter: Some("full".into()), exact: Some("parses_empty".into()) };
        assert!(!both.matches("parses_empty"));
    }

    #[test]
    fn classify_outcome_respects_should_panic() {
        assert_eq!(classify_outcome(Ok(()), false), (TestStatus::Passed, None));
        assert_eq!(
            classify_outcome(Err("panic: boom".into()), false),
            (TestStatus::Failed, Some("panic: boom".into())),
        );
        assert_eq!(classify_outcome(Err("panic: boom".into()), true), (TestStatus::Passed, None));
        let (status, msg) = classify_outcome(Ok(()), true);
        assert_eq!(status, TestStatus::Failed);
        assert!(msg.unwrap().contains("expected panic"));
    }
}
