// crates/cli/src/commands/bench.rs
//! `ubel bench <file>...` (TB2/TB3/TB4/TB5/TB6).

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use clap::Args;
use colored::Colorize;
use serde::Serialize;

use crate::commands::check::DiagnosticJson;
use crate::commands::{cfg_args::CfgArgs, check, handle_error, run as run_cmd, GlobalOpts, EXIT_DIAGNOSTICS, EXIT_OK, EXIT_USAGE};
use crate::output::{json_output, printer};
use crate::services::bench_runner::{
    self, AbbaReport, BenchCaseReport, BenchFileOutcome, BenchOverrides, BenchStatus,
    DEFAULT_BATCH_TARGET_US,
};
use crate::services::bench_stats::{CompareConfig, CompareEntry, CompareVerdict, DEFAULT_MIN_EFFECT_PCT};
use crate::services::pipeline;
use crate::services::test_runner::TestFilter;

#[derive(Args)]
pub struct BenchArgs {
    /// One or more .ubl files to discover `@bench` functions in
    #[arg(required_unless_present_all = ["abba_a", "abba_b"])]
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

    /// Save raw sample timings as a JSON baseline for later `--compare` runs
    #[arg(long, value_name = "PATH")]
    pub save_baseline: Option<PathBuf>,

    /// Compare measured benchmarks against a saved baseline JSON file
    #[arg(long, value_name = "PATH")]
    pub compare: Option<PathBuf>,

    /// Exit 1 when a statistically significant regression exceeds PCT% (requires --compare)
    #[arg(long, value_name = "PCT")]
    pub fail_on_regression: Option<f64>,

    /// Minimum practical delta percentage before calling a change improved or regressed
    #[arg(long, value_name = "PCT", default_value_t = DEFAULT_MIN_EFFECT_PCT)]
    pub min_effect: f64,

    /// Write a Markdown summary table to PATH
    #[arg(long, value_name = "PATH")]
    pub markdown: Option<PathBuf>,

    /// Enable adaptive batch sizing targeting 100 us per measured sample
    #[arg(long)]
    pub auto_batch: bool,

    /// Target duration per measured sample in microseconds (implies adaptive batching; must be >= 1)
    #[arg(long, value_name = "US")]
    pub target_sample_us: Option<u64>,

    /// Command A executable for interleaved ABBA comparison (requires --abba-b)
    #[arg(long, value_name = "BIN")]
    pub abba_a: Option<PathBuf>,

    /// Argument passed to --abba-a (repeatable)
    #[arg(long = "abba-a-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub abba_a_args: Vec<String>,

    /// Command B executable for interleaved ABBA comparison (requires --abba-a)
    #[arg(long, value_name = "BIN")]
    pub abba_b: Option<PathBuf>,

    /// Argument passed to --abba-b (repeatable)
    #[arg(long = "abba-b-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub abba_b_args: Vec<String>,

    /// Number of ABBA rounds (`A, B, B, A` per round; must be >= 1)
    #[arg(long, value_name = "N", default_value_t = 3)]
    pub abba_rounds: usize,

    /// Warmup pairs run before ABBA timing starts
    #[arg(long, value_name = "N", default_value_t = 1)]
    pub abba_warmup: usize,

    #[command(flatten)]
    pub cfg: CfgArgs,
}

#[derive(Serialize)]
struct AbbaOutput {
    ok:          bool,
    abba:        AbbaReport,
    duration_ms: f64,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    comparisons: Vec<CompareEntry>,
    summary:     BenchSummary,
}

pub fn run(args: BenchArgs, global: &GlobalOpts) -> i32 {
    let abba_mode = args.abba_a.is_some() || args.abba_b.is_some();
    if abba_mode && (args.abba_a.is_none() || args.abba_b.is_none()) {
        printer::error("`--abba-a` and `--abba-b` must be provided together");
        return EXIT_USAGE;
    }
    if args.iters == Some(0) {
        printer::error("`--iters` must be at least 1");
        return EXIT_USAGE;
    }
    if let Some(pct) = args.fail_on_regression {
        if args.compare.is_none() && !abba_mode {
            printer::error("`--fail-on-regression` requires `--compare` or `--abba-a`/`--abba-b`");
            return EXIT_USAGE;
        }
        if !pct.is_finite() || pct < 0.0 {
            printer::error("`--fail-on-regression` must be a finite number >= 0");
            return EXIT_USAGE;
        }
    }
    if !args.min_effect.is_finite() || args.min_effect < 0.0 {
        printer::error("`--min-effect` must be a finite number >= 0");
        return EXIT_USAGE;
    }
    if abba_mode {
        if !args.files.is_empty() {
            printer::error("positional `.ubl` files cannot be combined with `--abba-a`/`--abba-b`");
            return EXIT_USAGE;
        }
        if args.compare.is_some() || args.save_baseline.is_some() || args.list {
            printer::error("`--compare`, `--save-baseline`, and `--list` cannot be combined with ABBA mode");
            return EXIT_USAGE;
        }
        if args.abba_rounds == 0 {
            printer::error("`--abba-rounds` must be at least 1");
            return EXIT_USAGE;
        }
        let cfg = CompareConfig {
            max_regression_pct: args.fail_on_regression.unwrap_or(0.0),
            min_effect_pct:     args.min_effect,
            ..CompareConfig::default()
        };
        let cmd_a = args.abba_a.as_ref().unwrap();
        let cmd_b = args.abba_b.as_ref().unwrap();
        let started = Instant::now();
        let report = match bench_runner::run_abba_comparison(
            cmd_a,
            &args.abba_a_args,
            cmd_b,
            &args.abba_b_args,
            args.abba_rounds,
            args.abba_warmup,
            cfg,
        ) {
            Ok(r)    => r,
            Err(msg) => {
                printer::error(&msg);
                return EXIT_USAGE;
            }
        };
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(path) = &args.markdown {
            let md = bench_runner::render_abba_markdown(&report);
            if let Err(e) = fs::write(path, md) {
                printer::error(&format!("could not write markdown report `{}`: {e}", path.display()));
                return EXIT_USAGE;
            }
        }
        let has_regression = args.fail_on_regression.is_some()
            && report.comparison.verdict == CompareVerdict::Regressed;
        let ok = !has_regression;
        if global.json {
            json_output::print_result(AbbaOutput {
                ok,
                abba: report,
                duration_ms,
            });
            return if ok { EXIT_OK } else { EXIT_DIAGNOSTICS };
        }
        if !global.quiet || !ok {
            let c = &report.comparison;
            let label = match c.verdict {
                CompareVerdict::Improved     => c.verdict.as_label().green().to_string(),
                CompareVerdict::Regressed    => c.verdict.as_label().red().bold().to_string(),
                CompareVerdict::Unchanged    => c.verdict.as_label().to_string(),
                CompareVerdict::Inconclusive => c.verdict.as_label().yellow().to_string(),
            };
            let detail = match c.reason {
                Some(r) => format!(" ({})", r.as_label()),
                None    => String::new(),
            };
            let t_text = match c.welch_t {
                Some(t) => format!("t={t:.2}"),
                None    => "t=n/a".to_string(),
            };
            let p_text = match c.welch_p_value {
                Some(p) => bench_runner::format_p_value(p),
                None    => "p=n/a".to_string(),
            };
            println!(
                "abba A ({}) median={:.4} ms mean={:.4} ms ({} samples)",
                report.cmd_a, report.stats_a.median_ms, report.stats_a.mean_ms, report.stats_a.iterations
            );
            println!(
                "abba B ({}) median={:.4} ms mean={:.4} ms ({} samples)",
                report.cmd_b, report.stats_b.median_ms, report.stats_b.mean_ms, report.stats_b.iterations
            );
            println!(
                "abba B vs A ... {}{} median {:+.2}% mean {:+.2}% ({:.4} -> {:.4} ms, {}, {})",
                label, detail, c.median_delta_pct, c.mean_delta_pct,
                c.baseline_median_ms, c.candidate_median_ms, t_text, p_text
            );
            println!("abba finished in {duration_ms:.2} ms ({} rounds, {} warmup)", report.rounds, report.warmup);
        }
        return if ok { EXIT_OK } else { EXIT_DIAGNOSTICS };
    }
    let baseline = match &args.compare {
        Some(path) => match bench_runner::load_baseline(path) {
            Ok(b)    => Some(b),
            Err(msg) => {
                printer::error(&msg);
                return EXIT_USAGE;
            }
        },
        None => None,
    };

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
    let target_sample_ns = match args.target_sample_us {
        Some(0) => {
            printer::error("`--target-sample-us` must be at least 1");
            return EXIT_USAGE;
        }
        Some(us) => us.saturating_mul(1_000),
        None if args.auto_batch => DEFAULT_BATCH_TARGET_US * 1_000,
        None => 0,
    };
    let overrides = BenchOverrides {
        warmup: args.warmup,
        iters:  args.iters,
        target_sample_ns,
    };

    let started = Instant::now();
    let mut all_benchmarks: Vec<BenchCaseReport> = Vec::new();
    let mut all_warnings: Vec<String> = Vec::new();
    let mut all_diagnostics: Vec<DiagnosticJson> = Vec::new();
    let mut had_diagnostics = false;

    let ctx = match args.cfg.build_context(false) {
        Ok(ctx) => ctx,
        Err(err) => {
            printer::error(&format!("{err}"));
            return EXIT_USAGE;
        }
    };
    for path in &args.files {
        let file = path.display().to_string();
        match bench_runner::run_bench_file_with_ctx(path, &filter, overrides, args.list, workers, &ctx) {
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
    let comparisons = if let Some(base) = &baseline {
        let cfg = CompareConfig {
            max_regression_pct: args.fail_on_regression.unwrap_or(0.0),
            min_effect_pct:     args.min_effect,
            ..CompareConfig::default()
        };
        bench_runner::compare_against_baseline(base, &all_benchmarks, cfg)
    } else {
        Vec::new()
    };
    let has_regression = args.fail_on_regression.is_some()
        && comparisons.iter().any(|c| c.verdict == CompareVerdict::Regressed);

    if !args.list {
        if let Some(path) = &args.save_baseline {
            if let Err(msg) = bench_runner::save_baseline(path, &all_benchmarks) {
                printer::error(&msg);
                return EXIT_USAGE;
            }
        }
        if let Some(path) = &args.markdown {
            let md = bench_runner::render_markdown(&all_benchmarks, &comparisons);
            if let Err(e) = fs::write(path, md) {
                printer::error(&format!("could not write markdown report `{}`: {e}", path.display()));
                return EXIT_USAGE;
            }
        }
    }

    let ok = !had_diagnostics && failed == 0 && !has_regression;

    if global.json {
        json_output::print_result(BenchOutput {
            ok,
            listed:      args.list,
            benchmarks:  all_benchmarks,
            warnings:    all_warnings,
            diagnostics: all_diagnostics,
            comparisons,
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
                    let mut tags = String::new();
                    if s.noisy {
                        tags.push_str(" [NOISY]");
                    }
                    if s.bimodal {
                        tags.push_str(" [BIMODAL]");
                    }
                    let batch_tag = if b.batch_size > 1 {
                        format!(", batch={}", b.batch_size)
                    } else {
                        String::new()
                    };
                    let tput_tag = bench_runner::format_throughput(s)
                        .map(|t| format!(", {t}"))
                        .unwrap_or_default();
                    println!(
                        "bench {}::{} ... {} mean={:.4} ms median={:.4} ms p95={:.4} ms min={:.4} ms max={:.4} ms stddev={:.4} ms cv={:.1}% ci=[{:.4}, {:.4}] ms outliers={} ({} iters, {} warmup, {:.1} ops/s{}{}){}",
                        b.file, b.name, status_text,
                        s.mean_ms, s.median_ms, s.p95_ms, s.min_ms, s.max_ms, s.stddev_ms,
                        s.cv_pct, s.ci_low_ms, s.ci_high_ms, s.outliers,
                        b.iters, b.warmup, s.ops_per_sec, batch_tag, tput_tag, tags,
                    );
                }
                Some(s) => {
                    let mut tags = String::new();
                    if s.noisy {
                        tags.push_str(" [NOISY]");
                    }
                    if s.bimodal {
                        tags.push_str(" [BIMODAL]");
                    }
                    let batch_tag = if b.batch_size > 1 {
                        format!(", batch={}", b.batch_size)
                    } else {
                        String::new()
                    };
                    let tput_tag = bench_runner::format_throughput(s)
                        .map(|t| format!(", {t}"))
                        .unwrap_or_default();
                    println!(
                        "bench {}::{} ... {} mean={:.4} ms ({} iters, {:.1} ops/s{}{}){}",
                        b.file, b.name, status_text,
                        s.mean_ms, b.iters, s.ops_per_sec, batch_tag, tput_tag, tags,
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

    if !comparisons.is_empty() && (!global.quiet || has_regression) {
        println!("\ncomparison vs baseline:");
        for c in &comparisons {
            let label = match c.verdict {
                CompareVerdict::Improved     => c.verdict.as_label().green().to_string(),
                CompareVerdict::Regressed    => c.verdict.as_label().red().bold().to_string(),
                CompareVerdict::Unchanged    => c.verdict.as_label().to_string(),
                CompareVerdict::Inconclusive => c.verdict.as_label().yellow().to_string(),
            };
            let detail = match c.reason {
                Some(r) => format!(" ({})", r.as_label()),
                None    => String::new(),
            };
            let t_text = match c.welch_t {
                Some(t) => format!("t={t:.2}"),
                None    => "t=n/a".to_string(),
            };
            let p_text = match c.welch_p_value {
                Some(p) => bench_runner::format_p_value(p),
                None    => "p=n/a".to_string(),
            };
            println!(
                "  {}::{} ... {}{} median {:+.2}% mean {:+.2}% ({:.4} -> {:.4} ms, {}, {})",
                c.file, c.name, label, detail,
                c.median_delta_pct, c.mean_delta_pct,
                c.baseline_median_ms, c.candidate_median_ms, t_text, p_text,
            );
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
