// crates/cli/src/services/bench_runner.rs
//! Isolated `@bench` runner backing `ubel bench` (TB2/TB3/TB4/TB5/TB6).
//!
//! Each non-ignored benchmark constructs a fresh `Interpreter`, injects
//! sema's `int_literal_types` and `trait_call_sites`, prepares the program
//! without calling `main`, runs `warmup` untimed iterations, and times
//! `iters` measured iterations.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde::Serialize;
use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::root::Item;
use ubel_stratum::interpreter::value::{choose_batch_size, per_iter_ns, MAX_BENCH_BATCH};
use ubel_stratum::interpreter::Interpreter;

use crate::commands::CliError;
use crate::services::bench_stats::{
    self, AbbaSide, BaselineEntry, BenchBaseline, CompareConfig, CompareEntry,
    BASELINE_SCHEMA_VERSION,
};
use crate::services::pipeline::{self, CheckOutcome};
use crate::services::test_runner::TestFilter;

pub const DEFAULT_WARMUP: usize = 3;
pub const DEFAULT_ITERS: usize = 10;
pub const DEFAULT_BATCH_TARGET_US: u64 = 100;

#[derive(Debug, Clone, Copy, Default)]
pub struct BenchOverrides {
    pub warmup:           Option<usize>,
    pub iters:            Option<usize>,
    pub target_sample_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BenchStatus {
    Ok,
    Failed,
    Ignored,
}

impl BenchStatus {
    pub fn as_label(self) -> &'static str {
        match self {
            BenchStatus::Ok      => "ok",
            BenchStatus::Failed  => "FAILED",
            BenchStatus::Ignored => "ignored",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BenchStats {
    pub iterations:  usize,
    pub total_ms:    f64,
    pub mean_ms:     f64,
    pub min_ms:      f64,
    pub max_ms:      f64,
    pub median_ms:   f64,
    pub stddev_ms:   f64,
    pub ops_per_sec: f64,
    pub p95_ms:      f64,
    pub cv_pct:      f64,
    pub rel_mad_pct: f64,
    pub rel_iqr_pct: f64,
    pub ci_low_ms:   f64,
    pub ci_high_ms:  f64,
    pub outliers:    usize,
    pub noisy:       bool,
    pub bimodal:     bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_per_iter:    Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_per_sec:     Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements_per_iter: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements_per_sec:  Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchCaseReport {
    pub name:       String,
    pub file:       String,
    pub result:     BenchStatus,
    pub warmup:     usize,
    pub iters:      usize,
    pub batch_size: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats:   Option<BenchStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing)]
    pub samples_ns: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AbbaReport {
    pub cmd_a:      String,
    pub args_a:     Vec<String>,
    pub cmd_b:      String,
    pub args_b:     Vec<String>,
    pub rounds:     usize,
    pub warmup:     usize,
    pub schedule:   Vec<AbbaSide>,
    pub stats_a:    BenchStats,
    pub stats_b:    BenchStats,
    pub comparison: CompareEntry,
    #[serde(skip_serializing)]
    pub samples_a_ns: Vec<u64>,
    #[serde(skip_serializing)]
    pub samples_b_ns: Vec<u64>,
}

/// Format a Student-t p-value compactly for terminal and Markdown tables.
pub fn format_p_value(p: f64) -> String {
    if p < 0.0001 {
        "p<0.0001".to_string()
    } else {
        format!("p={p:.4}")
    }
}

fn time_command_once(cmd: &Path, args: &[String], label: &str) -> Result<u64, String> {
    let started = Instant::now();
    let status = Command::new(cmd)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("could not run {label} `{}`: {e}", cmd.display()))?;
    let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    if !status.success() {
        return Err(format!(
            "{label} `{}` exited with status {status}",
            cmd.display()
        ));
    }
    Ok(elapsed_ns)
}

/// Run two commands in interleaved `A, B, B, A` order and compare B against A.
pub fn run_abba_comparison(
    cmd_a:  &Path,
    args_a: &[String],
    cmd_b:  &Path,
    args_b: &[String],
    rounds: usize,
    warmup: usize,
    cfg:    CompareConfig,
) -> Result<AbbaReport, String> {
    if rounds == 0 {
        return Err("`--abba-rounds` must be at least 1".into());
    }
    for _ in 0..warmup {
        let _ = time_command_once(cmd_a, args_a, "ABBA side A")?;
        let _ = time_command_once(cmd_b, args_b, "ABBA side B")?;
    }
    let schedule = bench_stats::abba_schedule(rounds);
    let mut samples_a_ns = Vec::with_capacity(rounds * 2);
    let mut samples_b_ns = Vec::with_capacity(rounds * 2);
    for &side in &schedule {
        match side {
            AbbaSide::A => samples_a_ns.push(time_command_once(cmd_a, args_a, "ABBA side A")?),
            AbbaSide::B => samples_b_ns.push(time_command_once(cmd_b, args_b, "ABBA side B")?),
        }
    }
    let stats_a = summarize_samples(&samples_a_ns);
    let stats_b = summarize_samples(&samples_b_ns);
    let comparison = bench_stats::compare_samples("abba", "B vs A", &samples_a_ns, &samples_b_ns, cfg);
    Ok(AbbaReport {
        cmd_a: cmd_a.display().to_string(),
        args_a: args_a.to_vec(),
        cmd_b: cmd_b.display().to_string(),
        args_b: args_b.to_vec(),
        rounds,
        warmup,
        schedule,
        stats_a,
        stats_b,
        comparison,
        samples_a_ns,
        samples_b_ns,
    })
}

pub enum BenchFileOutcome {
    Diagnostics(CheckOutcome),
    Done {
        benchmarks: Vec<BenchCaseReport>,
        warnings:   Vec<String>,
    },
}

pub fn summarize_samples(samples_ns: &[u64]) -> BenchStats {
    if samples_ns.is_empty() {
        return BenchStats {
            iterations:  0,
            total_ms:    0.0,
            mean_ms:     0.0,
            min_ms:      0.0,
            max_ms:      0.0,
            median_ms:   0.0,
            stddev_ms:   0.0,
            ops_per_sec: 0.0,
            p95_ms:      0.0,
            cv_pct:      0.0,
            rel_mad_pct: 0.0,
            rel_iqr_pct: 0.0,
            ci_low_ms:   0.0,
            ci_high_ms:  0.0,
            outliers:          0,
            noisy:             false,
            bimodal:           false,
            bytes_per_iter:    None,
            bytes_per_sec:     None,
            elements_per_iter: None,
            elements_per_sec:  None,
        };
    }

    let mut sorted = samples_ns.to_vec();
    sorted.sort_unstable();

    let n = sorted.len() as f64;
    let total_ns: u128 = sorted.iter().map(|&x| x as u128).sum();
    let total_ms = total_ns as f64 / 1_000_000.0;
    let mean_ms = total_ms / n;
    let min_ms = sorted[0] as f64 / 1_000_000.0;
    let max_ms = sorted[sorted.len() - 1] as f64 / 1_000_000.0;

    let mid = sorted.len() / 2;
    let median_ms = if sorted.len() % 2 == 1 {
        sorted[mid] as f64 / 1_000_000.0
    } else {
        (sorted[mid - 1] as f64 + sorted[mid] as f64) / 2_000_000.0
    };

    let variance = if sorted.len() <= 1 {
        0.0
    } else {
        sorted
            .iter()
            .map(|&ns| {
                let d = (ns as f64 / 1_000_000.0) - mean_ms;
                d * d
            })
            .sum::<f64>()
            / n
    };
    let stddev_ms = variance.sqrt();
    let ops_per_sec = if mean_ms > 0.0 { 1000.0 / mean_ms } else { 0.0 };
    let sorted_ms: Vec<f64> = sorted.iter().map(|&ns| ns as f64 / 1_000_000.0).collect();
    let spread = bench_stats::compute_spread_metrics(&sorted_ms, mean_ms, median_ms, stddev_ms);

    BenchStats {
        iterations:  sorted.len(),
        total_ms,
        mean_ms,
        min_ms,
        max_ms,
        median_ms,
        stddev_ms,
        ops_per_sec,
        p95_ms:      spread.p95_ms,
        cv_pct:      spread.cv_pct,
        rel_mad_pct: spread.rel_mad_pct,
        rel_iqr_pct: spread.rel_iqr_pct,
        ci_low_ms:   spread.ci_low_ms,
        ci_high_ms:  spread.ci_high_ms,
        outliers:          spread.outliers,
        noisy:             spread.noisy,
        bimodal:           spread.bimodal,
        bytes_per_iter:    None,
        bytes_per_sec:     None,
        elements_per_iter: None,
        elements_per_sec:  None,
    }
}

/// Populate per-second throughput fields from optional per-iteration counts.
pub fn attach_throughput(
    stats:             &mut BenchStats,
    bytes_per_iter:    Option<u64>,
    elements_per_iter: Option<u64>,
) {
    stats.bytes_per_iter = bytes_per_iter;
    stats.bytes_per_sec = bytes_per_iter.map(|b| {
        if stats.ops_per_sec > 0.0 { b as f64 * stats.ops_per_sec } else { 0.0 }
    });
    stats.elements_per_iter = elements_per_iter;
    stats.elements_per_sec = elements_per_iter.map(|e| {
        if stats.ops_per_sec > 0.0 { e as f64 * stats.ops_per_sec } else { 0.0 }
    });
}

fn format_bytes_rate(bps: f64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    if bps >= GIB {
        format!("{:.2} GiB/s", bps / GIB)
    } else if bps >= MIB {
        format!("{:.2} MiB/s", bps / MIB)
    } else if bps >= KIB {
        format!("{:.1} KiB/s", bps / KIB)
    } else {
        format!("{bps:.0} B/s")
    }
}

fn format_elem_rate(eps: f64) -> String {
    if eps >= 1_000_000_000.0 {
        format!("{:.2} Gelem/s", eps / 1_000_000_000.0)
    } else if eps >= 1_000_000.0 {
        format!("{:.2} Melem/s", eps / 1_000_000.0)
    } else if eps >= 1_000.0 {
        format!("{:.1} kelem/s", eps / 1_000.0)
    } else {
        format!("{eps:.0} elem/s")
    }
}

/// Format declared byte and/or element throughput for CLI and Markdown output.
pub fn format_throughput(stats: &BenchStats) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(bps) = stats.bytes_per_sec {
        parts.push(format_bytes_rate(bps));
    }
    if let Some(eps) = stats.elements_per_sec {
        parts.push(format_elem_rate(eps));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

pub fn run_bench_file(
    path:      &Path,
    filter:    &TestFilter,
    overrides: BenchOverrides,
    list_only: bool,
    workers:   Option<usize>,
) -> Result<BenchFileOutcome, CliError> {
    let ctx = ubel_stratum::ast::cfg_filter::CfgContext::host_default(false);
    run_bench_file_with_ctx(path, filter, overrides, list_only, workers, &ctx)
}

pub fn run_bench_file_with_ctx(
    path:      &Path,
    filter:    &TestFilter,
    overrides: BenchOverrides,
    list_only: bool,
    workers:   Option<usize>,
    ctx:       &ubel_stratum::ast::cfg_filter::CfgContext,
) -> Result<BenchFileOutcome, CliError> {
    let file_display = path.display().to_string();
    let arena = AstArena::new();
    let (outcome, checked) = pipeline::compile_file_with_ctx(&arena, path, ctx)?;
    if !outcome.report.is_clean() {
        return Ok(BenchFileOutcome::Diagnostics(outcome));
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
            "warning: `{file_display}` defines `main`, which `ubel bench` ignores"
        ));
    }

    let selected: Vec<_> = sema_ctx.bench_fns.iter()
        .filter(|meta| filter.matches(&meta.name))
        .collect();

    if list_only {
        let benchmarks = selected.into_iter().map(|meta| {
            let warmup = overrides.warmup.or(meta.warmup).unwrap_or(DEFAULT_WARMUP);
            let iters = overrides.iters.or(meta.iters).unwrap_or(DEFAULT_ITERS);
            BenchCaseReport {
                name:       meta.name.clone(),
                file:       file_display.clone(),
                result:     if meta.ignore { BenchStatus::Ignored } else { BenchStatus::Ok },
                warmup,
                iters,
                batch_size: 1,
                stats:      None,
                message:    None,
                samples_ns: Vec::new(),
            }
        }).collect();
        return Ok(BenchFileOutcome::Done { benchmarks, warnings });
    }

    let mut benchmarks = Vec::with_capacity(selected.len());
    for meta in selected {
        let warmup = overrides.warmup.or(meta.warmup).unwrap_or(DEFAULT_WARMUP);
        let iters = overrides.iters.or(meta.iters).unwrap_or(DEFAULT_ITERS);

        if meta.ignore {
            benchmarks.push(BenchCaseReport {
                name:       meta.name.clone(),
                file:       file_display.clone(),
                result:     BenchStatus::Ignored,
                warmup,
                iters,
                batch_size: 1,
                stats:      None,
                message:    None,
                samples_ns: Vec::new(),
            });
            continue;
        }

        let mut interp = Interpreter::new(&arena);
        interp.set_int_literal_types(sema_ctx.int_literal_types.clone());
        interp.set_trait_call_sites(sema_ctx.trait_call_sites.clone());
        if let Some(n) = workers {
            interp.set_worker_count(n);
        }

        if let Err(init_err) = interp.prepare_program(&program) {
            benchmarks.push(BenchCaseReport {
                name:       meta.name.clone(),
                file:       file_display.clone(),
                result:     BenchStatus::Failed,
                warmup,
                iters,
                batch_size: 1,
                stats:      None,
                message:    Some(init_err),
                samples_ns: Vec::new(),
            });
            continue;
        }

        let mut failure: Option<String> = None;
        let mut samples_ns = Vec::with_capacity(iters);
        let mut batch_size: usize = 1;
        let mut bytes_per_iter: Option<u64> = None;
        let mut elements_per_iter: Option<u64> = None;

        if meta.has_bencher {
            match interp.run_prepared_bench_with_target(
                &program,
                &meta.name,
                warmup,
                iters,
                overrides.target_sample_ns,
            ) {
                Ok(report) => {
                    samples_ns = report.samples_ns;
                    batch_size = report.batch_size;
                    bytes_per_iter = report.bytes_per_iter;
                    elements_per_iter = report.elements_per_iter;
                }
                Err(err) => failure = Some(err),
            }
        } else {
            for _ in 0..warmup {
                if let Err(err) = interp.run_prepared_entry(&program, &meta.name) {
                    failure = Some(err);
                    break;
                }
            }

            if failure.is_none() && overrides.target_sample_ns > 0 {
                let probe_start = Instant::now();
                match interp.run_prepared_entry(&program, &meta.name) {
                    Ok(()) => {
                        let probe_ns = probe_start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                        batch_size = choose_batch_size(
                            probe_ns,
                            overrides.target_sample_ns,
                            MAX_BENCH_BATCH,
                        );
                    }
                    Err(err) => failure = Some(err),
                }
            }

            if failure.is_none() {
                for _ in 0..iters {
                    let started = Instant::now();
                    for _ in 0..batch_size {
                        if let Err(err) = interp.run_prepared_entry(&program, &meta.name) {
                            failure = Some(err);
                            break;
                        }
                    }
                    if failure.is_some() {
                        break;
                    }
                    let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                    samples_ns.push(per_iter_ns(elapsed_ns, batch_size));
                }
            }
        }

        if let Some(msg) = failure {
            benchmarks.push(BenchCaseReport {
                name:       meta.name.clone(),
                file:       file_display.clone(),
                result:     BenchStatus::Failed,
                warmup,
                iters,
                batch_size,
                stats:      None,
                message:    Some(msg),
                samples_ns: Vec::new(),
            });
        } else {
            let mut stats = summarize_samples(&samples_ns);
            attach_throughput(&mut stats, bytes_per_iter, elements_per_iter);
            benchmarks.push(BenchCaseReport {
                name:       meta.name.clone(),
                file:       file_display.clone(),
                result:     BenchStatus::Ok,
                warmup,
                iters,
                batch_size,
                stats:      Some(stats),
                message:    None,
                samples_ns,
            });
        }
    }

    Ok(BenchFileOutcome::Done { benchmarks, warnings })
}

pub fn save_baseline(path: &Path, benchmarks: &[BenchCaseReport]) -> Result<(), String> {
    let entries: Vec<BaselineEntry> = benchmarks
        .iter()
        .filter_map(|b| {
            if b.result != BenchStatus::Ok {
                return None;
            }
            let stats = b.stats.as_ref()?;
            Some(BaselineEntry {
                name:       b.name.clone(),
                file:       b.file.clone(),
                samples_ns: b.samples_ns.clone(),
                mean_ms:    stats.mean_ms,
                median_ms:  stats.median_ms,
                stddev_ms:  stats.stddev_ms,
            })
        })
        .collect();
    let baseline = BenchBaseline {
        schema_version: BASELINE_SCHEMA_VERSION,
        benchmarks:     entries,
    };
    let json = serde_json::to_string_pretty(&baseline)
        .map_err(|e| format!("could not serialize baseline: {e}"))?;
    fs::write(path, format!("{json}\n"))
        .map_err(|e| format!("could not write baseline `{}`: {e}", path.display()))
}

pub fn load_baseline(path: &Path) -> Result<BenchBaseline, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("could not read baseline `{}`: {e}", path.display()))?;
    let baseline: BenchBaseline = serde_json::from_str(&raw)
        .map_err(|e| format!("could not parse baseline `{}`: {e}", path.display()))?;
    if baseline.schema_version != BASELINE_SCHEMA_VERSION {
        return Err(format!(
            "unsupported baseline schema version {} in `{}` (expected {})",
            baseline.schema_version,
            path.display(),
            BASELINE_SCHEMA_VERSION
        ));
    }
    Ok(baseline)
}

pub fn compare_against_baseline(
    baseline:   &BenchBaseline,
    benchmarks: &[BenchCaseReport],
    cfg:        CompareConfig,
) -> Vec<CompareEntry> {
    let mut out = Vec::new();
    for b in benchmarks {
        if b.result != BenchStatus::Ok {
            continue;
        }
        let matched = baseline
            .benchmarks
            .iter()
            .find(|e| e.name == b.name && e.file == b.file)
            .or_else(|| baseline.benchmarks.iter().find(|e| e.name == b.name));
        if let Some(base_entry) = matched {
            out.push(bench_stats::compare_samples(
                &b.name,
                &b.file,
                &base_entry.samples_ns,
                &b.samples_ns,
                cfg,
            ));
        }
    }
    out
}

pub fn render_markdown(benchmarks: &[BenchCaseReport], comparisons: &[CompareEntry]) -> String {
    let mut out = String::new();
    out.push_str("| Benchmark | File | Median (ms) | Mean (ms) | p95 (ms) | CV (%) | 95% CI (ms) | Batch | Throughput | Flags |\n");
    out.push_str("| --- | --- | ---: | ---: | ---: | ---: | --- | ---: | --- | --- |\n");
    for b in benchmarks {
        if let Some(s) = &b.stats {
            let mut flags = Vec::new();
            if s.noisy {
                flags.push("NOISY");
            }
            if s.bimodal {
                flags.push("BIMODAL");
            }
            let flag_text = if flags.is_empty() { "-".to_string() } else { flags.join(", ") };
            let tput_text = format_throughput(s).unwrap_or_else(|| "-".to_string());
            out.push_str(&format!(
                "| `{}` | `{}` | {:.4} | {:.4} | {:.4} | {:.1} | [{:.4}, {:.4}] | {} | {} | {} |\n",
                b.name, b.file, s.median_ms, s.mean_ms, s.p95_ms, s.cv_pct,
                s.ci_low_ms, s.ci_high_ms, b.batch_size, tput_text, flag_text
            ));
        }
    }
    if !comparisons.is_empty() {
        out.push_str("\n| Benchmark | Baseline (ms) | Candidate (ms) | Median Delta | Mean Delta | p-value | Verdict |\n");
        out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | --- |\n");
        for c in comparisons {
            let verdict = match c.reason {
                Some(r) => format!("{} ({})", c.verdict.as_label(), r.as_label()),
                None    => c.verdict.as_label().to_string(),
            };
            let p_text = c
                .welch_p_value
                .map(|p| if p < 0.0001 { "<0.0001".to_string() } else { format!("{p:.4}") })
                .unwrap_or_else(|| "n/a".to_string());
            out.push_str(&format!(
                "| `{}` | {:.4} | {:.4} | {:+.2}% | {:+.2}% | {} | {} |\n",
                c.name, c.baseline_median_ms, c.candidate_median_ms,
                c.median_delta_pct, c.mean_delta_pct, p_text, verdict
            ));
        }
    }
    out
}

pub fn render_abba_markdown(report: &AbbaReport) -> String {
    let mut out = String::new();
    out.push_str("| Side | Command | Samples | Median (ms) | Mean (ms) | p95 (ms) | CV (%) | 95% CI (ms) |\n");
    out.push_str("| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |\n");
    for (side, cmd, args, s) in [
        ("A", &report.cmd_a, &report.args_a, &report.stats_a),
        ("B", &report.cmd_b, &report.args_b, &report.stats_b),
    ] {
        let full = if args.is_empty() {
            cmd.clone()
        } else {
            format!("{cmd} {}", args.join(" "))
        };
        out.push_str(&format!(
            "| {side} | `{full}` | {} | {:.4} | {:.4} | {:.4} | {:.1} | [{:.4}, {:.4}] |\n",
            s.iterations, s.median_ms, s.mean_ms, s.p95_ms, s.cv_pct, s.ci_low_ms, s.ci_high_ms
        ));
    }
    let c = &report.comparison;
    let verdict = match c.reason {
        Some(r) => format!("{} ({})", c.verdict.as_label(), r.as_label()),
        None    => c.verdict.as_label().to_string(),
    };
    let p_text = c
        .welch_p_value
        .map(|p| if p < 0.0001 { "<0.0001".to_string() } else { format!("{p:.4}") })
        .unwrap_or_else(|| "n/a".to_string());
    out.push_str("\n| Comparison | A Median (ms) | B Median (ms) | Median Delta | Mean Delta | p-value | Verdict |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | --- |\n");
    out.push_str(&format!(
        "| B vs A | {:.4} | {:.4} | {:+.2}% | {:+.2}% | {} | {} |\n",
        c.baseline_median_ms, c.candidate_median_ms, c.median_delta_pct, c.mean_delta_pct,
        p_text, verdict
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_samples_handles_empty_and_single() {
        let empty = summarize_samples(&[]);
        assert_eq!(empty.iterations, 0);
        assert_eq!(empty.mean_ms, 0.0);
        assert_eq!(empty.ops_per_sec, 0.0);

        let one = summarize_samples(&[2_000_000]);
        assert_eq!(one.iterations, 1);
        assert!((one.mean_ms - 2.0).abs() < 1e-9);
        assert!((one.median_ms - 2.0).abs() < 1e-9);
        assert_eq!(one.stddev_ms, 0.0);
        assert!((one.ops_per_sec - 500.0).abs() < 1e-6);
    }

    #[test]
    fn summarize_samples_computes_median_and_stddev() {
        // Sorted: 1ms, 2ms, 3ms, 4ms -> mean=2.5ms, median=2.5ms, stddev=sqrt(1.25)ms
        let stats = summarize_samples(&[4_000_000, 1_000_000, 3_000_000, 2_000_000]);
        assert_eq!(stats.iterations, 4);
        assert!((stats.total_ms - 10.0).abs() < 1e-9);
        assert!((stats.mean_ms - 2.5).abs() < 1e-9);
        assert!((stats.min_ms - 1.0).abs() < 1e-9);
        assert!((stats.max_ms - 4.0).abs() < 1e-9);
        assert!((stats.median_ms - 2.5).abs() < 1e-9);
        assert!((stats.stddev_ms - 1.25_f64.sqrt()).abs() < 1e-9);
        assert!((stats.ops_per_sec - 400.0).abs() < 1e-6);
    }

    #[test]
    fn throughput_computation_and_formatting() {
        let mut stats = summarize_samples(&[1_000_000]); // 1 ms -> 1000 ops/s
        assert_eq!(format_throughput(&stats), None);

        attach_throughput(&mut stats, Some(1024), Some(2000));
        assert_eq!(stats.bytes_per_iter, Some(1024));
        assert_eq!(stats.elements_per_iter, Some(2000));
        assert!((stats.bytes_per_sec.unwrap() - 1_024_000.0).abs() < 1e-6);
        assert!((stats.elements_per_sec.unwrap() - 2_000_000.0).abs() < 1e-6);
        assert_eq!(
            format_throughput(&stats).as_deref(),
            Some("1000.0 KiB/s, 2.00 Melem/s")
        );
    }

    #[test]
    fn render_markdown_includes_batch_and_throughput() {
        let mut stats = summarize_samples(&[1_000_000]);
        attach_throughput(&mut stats, Some(1024 * 1024), None);
        let report = BenchCaseReport {
            name:       "copy_buf".into(),
            file:       "b.ubl".into(),
            result:     BenchStatus::Ok,
            warmup:     1,
            iters:      1,
            batch_size: 8,
            stats:      Some(stats),
            message:    None,
            samples_ns: vec![1_000_000],
        };
        let md = render_markdown(&[report], &[]);
        assert!(md.contains("| Batch | Throughput |"));
        assert!(md.contains("| 8 | 1000.00 MiB/s |"));
    }

    #[test]
    fn format_p_value_and_render_abba_markdown() {
        assert_eq!(format_p_value(0.00001), "p<0.0001");
        assert_eq!(format_p_value(0.03421), "p=0.0342");
        let base = [10_000_000, 10_050_000, 9_950_000, 10_020_000, 9_980_000, 10_010_000];
        let cand = [12_000_000, 12_050_000, 11_950_000, 12_020_000, 11_980_000, 12_010_000];
        let cmp = bench_stats::compare_samples("abba", "B vs A", &base, &cand, CompareConfig::default());
        let report = AbbaReport {
            cmd_a: "ubel".into(),
            args_a: vec!["run".into(), "a.ubl".into()],
            cmd_b: "./a".into(),
            args_b: Vec::new(),
            rounds: 3,
            warmup: 1,
            schedule: bench_stats::abba_schedule(3),
            stats_a: summarize_samples(&base),
            stats_b: summarize_samples(&cand),
            comparison: cmp,
            samples_a_ns: base.to_vec(),
            samples_b_ns: cand.to_vec(),
        };
        let md = render_abba_markdown(&report);
        assert!(md.contains("| Side | Command |"));
        assert!(md.contains("| p-value | Verdict |"));
        assert!(md.contains("<0.0001"));
    }
}
