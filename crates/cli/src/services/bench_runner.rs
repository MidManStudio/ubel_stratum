// crates/cli/src/services/bench_runner.rs
//! Isolated `@bench` runner backing `ubel bench` (TB2 MVP).
//!
//! Each non-ignored benchmark constructs a fresh `Interpreter`, injects
//! sema's `int_literal_types` and `trait_call_sites`, prepares the program
//! without calling `main`, runs `warmup` untimed iterations, and times
//! `iters` measured iterations.

use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::root::Item;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::modules::compile_project;

use crate::commands::CliError;
use crate::services::pipeline::{self, CheckOutcome, EntrySources};
use crate::services::test_runner::TestFilter;

pub const DEFAULT_WARMUP: usize = 3;
pub const DEFAULT_ITERS: usize = 10;

#[derive(Debug, Clone, Copy, Default)]
pub struct BenchOverrides {
    pub warmup: Option<usize>,
    pub iters:  Option<usize>,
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
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchCaseReport {
    pub name:   String,
    pub file:   String,
    pub result: BenchStatus,
    pub warmup: usize,
    pub iters:  usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats:   Option<BenchStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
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

    BenchStats {
        iterations: sorted.len(),
        total_ms,
        mean_ms,
        min_ms,
        max_ms,
        median_ms,
        stddev_ms,
        ops_per_sec,
    }
}

pub fn run_bench_file(
    path:      &Path,
    filter:    &TestFilter,
    overrides: BenchOverrides,
    list_only: bool,
    workers:   Option<usize>,
) -> Result<BenchFileOutcome, CliError> {
    let file_display = path.display().to_string();
    let outcome = pipeline::check_file(path)?;
    if !outcome.report.is_clean() {
        return Ok(BenchFileOutcome::Diagnostics(outcome));
    }

    let sources = EntrySources::new(path, outcome.source);
    let arena = AstArena::new();
    let checked = compile_project(&arena, &sources.name, &sources)
        .checked
        .ok_or_else(|| CliError::Internal("the program changed after it was checked".into()))?;
    let (program, sema_ctx) = (checked.program, checked.sema);

    let mut warnings = Vec::new();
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
                name:    meta.name.clone(),
                file:    file_display.clone(),
                result:  if meta.ignore { BenchStatus::Ignored } else { BenchStatus::Ok },
                warmup,
                iters,
                stats:   None,
                message: None,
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
                name:    meta.name.clone(),
                file:    file_display.clone(),
                result:  BenchStatus::Ignored,
                warmup,
                iters,
                stats:   None,
                message: None,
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
                name:    meta.name.clone(),
                file:    file_display.clone(),
                result:  BenchStatus::Failed,
                warmup,
                iters,
                stats:   None,
                message: Some(init_err),
            });
            continue;
        }

        let mut failure: Option<String> = None;
        let mut samples_ns = Vec::with_capacity(iters);

        if meta.has_bencher {
            match interp.run_prepared_bench(&program, &meta.name, warmup, iters) {
                Ok(samples) => samples_ns = samples,
                Err(err)    => failure = Some(err),
            }
        } else {
            for _ in 0..warmup {
                if let Err(err) = interp.run_prepared_entry(&program, &meta.name) {
                    failure = Some(err);
                    break;
                }
            }

            if failure.is_none() {
                for _ in 0..iters {
                    let started = Instant::now();
                    match interp.run_prepared_entry(&program, &meta.name) {
                        Ok(()) => samples_ns.push(started.elapsed().as_nanos().min(u64::MAX as u128) as u64),
                        Err(err) => {
                            failure = Some(err);
                            break;
                        }
                    }
                }
            }
        }

        if let Some(msg) = failure {
            benchmarks.push(BenchCaseReport {
                name:    meta.name.clone(),
                file:    file_display.clone(),
                result:  BenchStatus::Failed,
                warmup,
                iters,
                stats:   None,
                message: Some(msg),
            });
        } else {
            benchmarks.push(BenchCaseReport {
                name:    meta.name.clone(),
                file:    file_display.clone(),
                result:  BenchStatus::Ok,
                warmup,
                iters,
                stats:   Some(summarize_samples(&samples_ns)),
                message: None,
            });
        }
    }

    Ok(BenchFileOutcome::Done { benchmarks, warnings })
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
}
