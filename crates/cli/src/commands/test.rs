// crates/cli/src/commands/test.rs
//! `ubel test <file>...`.

use std::path::PathBuf;
use std::time::Instant;

use clap::Args;
use colored::Colorize;
use serde::Serialize;

use crate::commands::check::DiagnosticJson;
use crate::commands::{cfg_args::CfgArgs, check, handle_error, run as run_cmd, GlobalOpts, EXIT_DIAGNOSTICS, EXIT_OK, EXIT_USAGE};
use crate::output::{json_output, printer};
use crate::services::pipeline;
use crate::services::test_runner::{self, TestCaseReport, TestFileOutcome, TestFilter, TestStatus};

#[derive(Args)]
pub struct TestArgs {
    /// One or more .ubl files to discover `@test` functions in
    #[arg(required = true)]
    pub files: Vec<PathBuf>,

    /// Run only tests whose name contains SUBSTR
    #[arg(long, value_name = "SUBSTR")]
    pub filter: Option<String>,

    /// Run only the test whose name equals NAME
    #[arg(long, value_name = "NAME")]
    pub exact: Option<String>,

    /// List discovered tests without running them
    #[arg(long)]
    pub list: bool,

    /// Worker threads for async tests using `Task.spawn` (default: logical cores minus one, at
    /// least one; `UBEL_WORKERS` sets it when this flag is absent; 0 runs with no workers)
    #[arg(long, value_name = "N")]
    pub workers: Option<usize>,

    /// Stop each test after N interpreter steps (must be >= 1)
    #[arg(long, value_name = "N")]
    pub max_steps: Option<u64>,

    #[command(flatten)]
    pub cfg: CfgArgs,
}

#[derive(Serialize)]
struct TestSummary {
    passed:      usize,
    failed:      usize,
    ignored:     usize,
    total:       usize,
    duration_ms: f64,
}

#[derive(Serialize)]
struct TestOutput {
    ok:          bool,
    listed:      bool,
    tests:       Vec<TestCaseReport>,
    warnings:    Vec<String>,
    diagnostics: Vec<DiagnosticJson>,
    summary:     TestSummary,
}

pub fn run(args: TestArgs, global: &GlobalOpts) -> i32 {
    if args.max_steps == Some(0) {
        printer::error("`--max-steps` must be at least 1");
        return EXIT_USAGE;
    }
    let workers = match run_cmd::read_workers_env()
        .and_then(|env| run_cmd::resolve_workers(args.workers, env.as_deref()))
    {
        Ok(n)    => n,
        Err(msg) => {
            printer::error(&msg);
            return EXIT_USAGE;
        }
    };

    let filter = TestFilter {
        filter: args.filter,
        exact:  args.exact,
    };
    let started = Instant::now();

    let mut all_tests: Vec<TestCaseReport> = Vec::new();
    let mut all_warnings: Vec<String> = Vec::new();
    let mut all_diagnostics: Vec<DiagnosticJson> = Vec::new();
    let mut had_diagnostics = false;

    let ctx = match args.cfg.build_context(true) {
        Ok(ctx) => ctx,
        Err(err) => {
            printer::error(&format!("{err}"));
            return EXIT_USAGE;
        }
    };
    for path in &args.files {
        let file = path.display().to_string();
        match test_runner::run_test_file_with_ctx(path, &filter, args.list, workers, args.max_steps, &ctx) {
            Ok(TestFileOutcome::Diagnostics(outcome)) => {
                had_diagnostics = true;
                if global.json {
                    all_diagnostics.extend(pipeline::to_json(&outcome.report));
                } else {
                    let _ = check::report(&file, &outcome, global);
                }
            }
            Ok(TestFileOutcome::Done { tests, warnings }) => {
                all_warnings.extend(warnings);
                all_tests.extend(tests);
            }
            Err(e) => {
                return handle_error(&e);
            }
        }
    }

    let elapsed = started.elapsed();
    let duration_ms = elapsed.as_secs_f64() * 1000.0;
    let passed = all_tests.iter().filter(|t| t.result == TestStatus::Passed).count();
    let failed = all_tests.iter().filter(|t| t.result == TestStatus::Failed).count();
    let ignored = all_tests.iter().filter(|t| t.result == TestStatus::Ignored).count();
    let total = all_tests.len();
    let ok = !had_diagnostics && failed == 0;

    if global.json {
        json_output::print_result(TestOutput {
            ok,
            listed:      args.list,
            tests:       all_tests,
            warnings:    all_warnings,
            diagnostics: all_diagnostics,
            summary: TestSummary {
                passed,
                failed,
                ignored,
                total,
                duration_ms,
            },
        });
        return if ok { EXIT_OK } else { EXIT_DIAGNOSTICS };
    }

    for w in &all_warnings {
        eprintln!("{}", w.yellow());
    }

    if args.list {
        for t in &all_tests {
            if t.result == TestStatus::Ignored {
                println!("{}::{} (ignored)", t.file, t.name);
            } else {
                println!("{}::{}", t.file, t.name);
            }
        }
        return if had_diagnostics { EXIT_DIAGNOSTICS } else { EXIT_OK };
    }

    for t in &all_tests {
        let should_print = !global.quiet || t.result == TestStatus::Failed;
        if should_print {
            let status_text = match t.result {
                TestStatus::Passed  => t.result.as_label().green().to_string(),
                TestStatus::Failed  => t.result.as_label().red().bold().to_string(),
                TestStatus::Ignored => t.result.as_label().yellow().to_string(),
            };
            if global.verbose {
                println!(
                    "test {}::{} ... {} ({:.2} ms)",
                    t.file, t.name, status_text, t.duration_ms
                );
            } else {
                println!("test {}::{} ... {}", t.file, t.name, status_text);
            }
            if t.result == TestStatus::Failed {
                if let Some(msg) = &t.message {
                    for line in msg.lines() {
                        eprintln!("    {line}");
                    }
                }
            }
        }
    }

    if !global.quiet || !ok {
        let verdict = if ok {
            "ok".green().bold().to_string()
        } else {
            "FAILED".red().bold().to_string()
        };
        println!(
            "\ntest result: {verdict}. {passed} passed; {failed} failed; {ignored} ignored; finished in {duration_ms:.2} ms"
        );
    }

    if ok { EXIT_OK } else { EXIT_DIAGNOSTICS }
}
