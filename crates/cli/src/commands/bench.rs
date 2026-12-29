// crates/cli/src/commands/bench.rs
//! `ubel bench <file>...` (TB2 MVP).

use std::path::PathBuf;
use std::time::Instant;

use clap::Args;
use colored::Colorize;
use serde::Serialize;

use crate::commands::check::DiagnosticJson;
use crate::commands::{check, handle_error, run as run_cmd, GlobalOpts, EXIT_DIAGNOSTICS, EXIT_OK, EXIT_USAGE};
use crate::output::{json_output, printer};
use crate::services::bench_runner::{
    self, BenchCaseReport, BenchFileOutcome, BenchOverrides, BenchStatus,
};
use crate::services::pipeline;
use crate::services::test_runner::TestFilter;

#[derive(Args)]
pub struct BenchArgs {
    /// One or more .ubl files to discover `@bench` functions in
    #[arg(required = true)]
    pub files: Vec<PathBuf>,

    /// Run only benchmarks whose name contains SUBSTR
    #[arg(long, value_name = "SUBSTR")]
    pub filter: Option<String>,

    /// Run only the benchmark whose name equals NAME
    #[arg(long, value_name = "NAME")]
    pub exact: Option<String>,

    /// Override warmup iterations for every benchmark
    #[arg(long, value_name = "N")]
    pub warmup: Option<usize>,

    /// Override measured iterations for every benchmark (must be >= 1)
    #[arg(long, value_name = "N")]
    pub iters: Option<usize>,

    /// List discovered benchmarks without running them
    #[arg(long)]
    pub list: bool,

    /// Worker threads for programs using `Task.spawn` (default: logical cores minus one, at
    /// least one; `UBEL_WORKERS` sets it when this flag is absent; 0 runs with no workers)
    #[arg(long, value_name = "N")]
    pub workers: Option<usize>,
}

#[derive(Serialize)]
struct BenchSummary {
    measured:    usize,
    failed:      usize,
    ignored:     usize,
    total:       usize,
    duration_ms: f64,
}

#[derive(Serialize)]
struct BenchOutput {
    ok:          bool,
    listed:      bool,
    benchmarks:  Vec<BenchCaseReport>,
    warnings:    Vec<String>,
    diagnostics: Vec<DiagnosticJson>,
    summary:     BenchSummary,
}

pub fn run(args: BenchArgs, global: &GlobalOpts) -> i32 {
    if args.iters == Some(0) {
        printer::error("`--iters` must be at least 1");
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
    let overrides = BenchOverrides {
        warmup: args.warmup,
        iters:  args.iters,
    };

    let started = Instant::now();
    let mut all_benchmarks: Vec<BenchCaseReport> = Vec::new();
    let mut all_warnings: Vec<String> = Vec::new();
    let mut all_diagnostics: Vec<DiagnosticJson> = Vec::new();
    let mut had_diagnostics = false;

    for path in &args.files {
        let file = path.display().to_string();
        match bench_runner::run_bench_file(path, &filter, overrides, args.list, workers) {
            Ok(BenchFileOutcome::Diagnostics(outcome)) => {
                had_diagnostics = true;
                if global.json {
                    all_diagnostics.extend(pipeline::to_json(&outcome.report));
                } else {
                    let _ = check::report(&file, &outcome, global);
                }
            }
            Ok(BenchFileOutcome::Done { benchmarks, warnings }) => {
                all_warnings.extend(warnings);
                all_benchmarks.extend(benchmarks);
            }
            Err(e) => {
                return handle_error(&e);
            }
        }
    }

    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    let measured = all_benchmarks.iter().filter(|b| b.result == BenchStatus::Ok).count();
    let failed = all_benchmarks.iter().filter(|b| b.result == BenchStatus::Failed).count();
    let ignored = all_benchmarks.iter().filter(|b| b.result == BenchStatus::Ignored).count();
    let total = all_benchmarks.len();
    let ok = !had_diagnostics && failed == 0;

    if global.json {
        json_output::print_result(BenchOutput {
            ok,
            listed:      args.list,
            benchmarks:  all_benchmarks,
            warnings:    all_warnings,
            diagnostics: all_diagnostics,
            summary: BenchSummary {
                measured,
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
        for b in &all_benchmarks {
            if b.result == BenchStatus::Ignored {
                println!("{}::{} (ignored)", b.file, b.name);
            } else {
                println!("{}::{}", b.file, b.name);
            }
        }
        return if had_diagnostics { EXIT_DIAGNOSTICS } else { EXIT_OK };
    }

    for b in &all_benchmarks {
        let should_print = !global.quiet || b.result == BenchStatus::Failed;
        if should_print {
            let status_text = match b.result {
                BenchStatus::Ok      => b.result.as_label().green().to_string(),
                BenchStatus::Failed  => b.result.as_label().red().bold().to_string(),
                BenchStatus::Ignored => b.result.as_label().yellow().to_string(),
            };
            match &b.stats {
                Some(s) if global.verbose => {
                    println!(
                        "bench {}::{} ... {} mean={:.4} ms median={:.4} ms min={:.4} ms max={:.4} ms stddev={:.4} ms ({} iters, {} warmup, {:.1} ops/s)",
                        b.file, b.name, status_text,
                        s.mean_ms, s.median_ms, s.min_ms, s.max_ms, s.stddev_ms,
                        b.iters, b.warmup, s.ops_per_sec,
                    );
                }
                Some(s) => {
                    println!(
                        "bench {}::{} ... {} mean={:.4} ms ({} iters, {:.1} ops/s)",
                        b.file, b.name, status_text,
                        s.mean_ms, b.iters, s.ops_per_sec,
                    );
                }
                None => {
                    println!("bench {}::{} ... {}", b.file, b.name, status_text);
                }
            }
            if b.result == BenchStatus::Failed {
                if let Some(msg) = &b.message {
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
            "
bench result: {verdict}. {measured} measured; {failed} failed; {ignored} ignored; finished in {duration_ms:.2} ms"
        );
    }

    if ok { EXIT_OK } else { EXIT_DIAGNOSTICS }
}
