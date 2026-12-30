// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_cli.md, section "services/bench_stats.rs"
// ============================================================================

// crates/cli/src/services/bench_stats.rs
//! Deterministic statistical helpers and baseline comparison for `ubel bench` (TB4/TB6).
//!
//! Pure functions only: no filesystem access, no wall-clock calls, and no global
//! RNG state. The bootstrap uses a fixed-seed SplitMix64 generator so identical
//! sample vectors always produce identical confidence intervals.

use serde::{Deserialize, Serialize};

/// Fixed seed matching Blood's `std/perf/stats.blood` for reproducible CIs.
pub const BOOTSTRAP_SEED: u64 = 0xb100_d000_5eed_7777;
pub const DEFAULT_BOOTSTRAP_RESAMPLES: usize = 2_000;
pub const DEFAULT_MIN_SAMPLES: usize = 6;
pub const DEFAULT_MIN_EFFECT_PCT: f64 = 1.0;
pub const DEFAULT_ALPHA: f64 = 0.05;
pub const MAX_RELATIVE_IQR_PCT: f64 = 10.0;
pub const MAX_RELATIVE_MAD_PCT: f64 = 8.0;
pub const MAX_CV_PCT: f64 = 10.0;
pub const MAX_RELATIVE_GAP: f64 = 0.10;
pub const BASELINE_SCHEMA_VERSION: u32 = 1;

const NS_PER_MS: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_index(&mut self, len: usize) -> usize {
        (self.next_u64() as usize) % len
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpreadMetrics {
    pub p95_ms:      f64,
    pub cv_pct:      f64,
    pub rel_mad_pct: f64,
    pub rel_iqr_pct: f64,
    pub ci_low_ms:   f64,
    pub ci_high_ms:  f64,
    pub outliers:    usize,
    pub noisy:       bool,
    pub bimodal:     bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareVerdict {
    Improved,
    Regressed,
    Unchanged,
    Inconclusive,
}

impl CompareVerdict {
    pub fn as_label(self) -> &'static str {
        match self {
            CompareVerdict::Improved     => "improved",
            CompareVerdict::Regressed    => "REGRESSED",
            CompareVerdict::Unchanged    => "unchanged",
            CompareVerdict::Inconclusive => "inconclusive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InconclusiveReason {
    InsufficientSamples,
    InvalidSamples,
    OverlappingCi,
    MeanMedianDisagree,
    Noisy,
    Bimodal,
}

impl InconclusiveReason {
    pub fn as_label(self) -> &'static str {
        match self {
            InconclusiveReason::InsufficientSamples => "insufficient samples",
            InconclusiveReason::InvalidSamples      => "invalid samples",
            InconclusiveReason::OverlappingCi       => "overlapping CI",
            InconclusiveReason::MeanMedianDisagree  => "mean/median disagree",
            InconclusiveReason::Noisy               => "noisy host",
            InconclusiveReason::Bimodal             => "bimodal samples",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CompareConfig {
    pub max_regression_pct:  f64,
    pub min_effect_pct:      f64,
    pub min_samples:         usize,
    pub bootstrap_resamples: usize,
}

impl Default for CompareConfig {
    fn default() -> Self {
        Self {
            max_regression_pct:  0.0,
            min_effect_pct:      DEFAULT_MIN_EFFECT_PCT,
            min_samples:         DEFAULT_MIN_SAMPLES,
            bootstrap_resamples: DEFAULT_BOOTSTRAP_RESAMPLES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbbaSide {
    A,
    B,
}

/// Deterministic ABBA schedule (`A, B, B, A` repeated `rounds` times).
/// Each round collects two samples for A and two samples for B while canceling linear drift.
pub fn abba_schedule(rounds: usize) -> Vec<AbbaSide> {
    let mut out = Vec::with_capacity(rounds.saturating_mul(4));
    for _ in 0..rounds {
        out.push(AbbaSide::A);
        out.push(AbbaSide::B);
        out.push(AbbaSide::B);
        out.push(AbbaSide::A);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompareEntry {
    pub name:               String,
    pub file:               String,
    pub baseline_mean_ms:   f64,
    pub candidate_mean_ms:  f64,
    pub baseline_median_ms: f64,
    pub candidate_median_ms: f64,
    pub mean_delta_pct:     f64,
    pub median_delta_pct:   f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub welch_t:            Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub welch_df:           Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub welch_p_value:      Option<f64>,
    pub welch_significant:  bool,
    pub ci_ratio_low:       f64,
    pub ci_ratio_high:      f64,
    pub verdict:            CompareVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason:             Option<InconclusiveReason>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaselineEntry {
    pub name:       String,
    pub file:       String,
    pub samples_ns: Vec<u64>,
    pub mean_ms:    f64,
    pub median_ms:  f64,
    pub stddev_ms:  f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchBaseline {
    pub schema_version: u32,
    pub benchmarks:     Vec<BaselineEntry>,
}

pub fn median_sorted(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

pub fn quantile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let clamped = p.clamp(0.0, 1.0);
    let idx = clamped * ((sorted.len() - 1) as f64);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = idx - (lo as f64);
        sorted[lo] + frac * (sorted[hi] - sorted[lo])
    }
}

pub fn relative_mad_pct(sorted: &[f64], median: f64) -> f64 {
    if sorted.is_empty() || median <= 0.0 {
        return 0.0;
    }
    let mut abs_devs: Vec<f64> = sorted.iter().map(|&x| (x - median).abs()).collect();
    abs_devs.sort_by(|a, b| a.total_cmp(b));
    let mad = median_sorted(&abs_devs);
    (mad / median) * 100.0
}

pub fn relative_iqr_pct(sorted: &[f64], median: f64) -> f64 {
    if sorted.len() < 2 || median <= 0.0 {
        return 0.0;
    }
    let q1 = quantile_sorted(sorted, 0.25);
    let q3 = quantile_sorted(sorted, 0.75);
    ((q3 - q1) / median) * 100.0
}

pub fn outlier_count_iqr(sorted: &[f64]) -> usize {
    if sorted.len() < 4 {
        return 0;
    }
    let q1 = quantile_sorted(sorted, 0.25);
    let q3 = quantile_sorted(sorted, 0.75);
    let iqr = q3 - q1;
    let lo = q1 - 3.0 * iqr;
    let hi = q3 + 3.0 * iqr;
    sorted.iter().filter(|&&x| x < lo || x > hi).count()
}

pub fn is_bimodal(sorted: &[f64], max_relative_gap: f64) -> bool {
    if sorted.len() < 6 {
        return false;
    }
    let med = median_sorted(sorted);
    if med <= 0.0 {
        return false;
    }
    for i in 1..(sorted.len() - 2) {
        if (sorted[i + 1] - sorted[i]) / med > max_relative_gap {
            return true;
        }
    }
    false
}

pub fn bootstrap_median_ci(samples_ms: &[f64], resamples: usize) -> (f64, f64) {
    if samples_ms.is_empty() {
        return (0.0, 0.0);
    }
    if samples_ms.len() == 1 || resamples == 0 {
        return (samples_ms[0], samples_ms[0]);
    }
    let mut rng = SplitMix64::new(BOOTSTRAP_SEED);
    let n = samples_ms.len();
    let mut draw = Vec::with_capacity(n);
    let mut medians = Vec::with_capacity(resamples);
    for _ in 0..resamples {
        draw.clear();
        for _ in 0..n {
            draw.push(samples_ms[rng.next_index(n)]);
        }
        draw.sort_by(|a, b| a.total_cmp(b));
        medians.push(median_sorted(&draw));
    }
    medians.sort_by(|a, b| a.total_cmp(b));
    (quantile_sorted(&medians, 0.025), quantile_sorted(&medians, 0.975))
}

pub fn bootstrap_ratio_ci(
    baseline_ms:  &[f64],
    candidate_ms: &[f64],
    resamples:    usize,
) -> (f64, f64) {
    if baseline_ms.is_empty() || candidate_ms.is_empty() || resamples == 0 {
        return (1.0, 1.0);
    }
    let mut rng = SplitMix64::new(BOOTSTRAP_SEED);
    let nb = baseline_ms.len();
    let nc = candidate_ms.len();
    let mut draw_b = Vec::with_capacity(nb);
    let mut draw_c = Vec::with_capacity(nc);
    let mut ratios = Vec::with_capacity(resamples);
    for _ in 0..resamples {
        draw_b.clear();
        draw_c.clear();
        for _ in 0..nb {
            draw_b.push(baseline_ms[rng.next_index(nb)]);
        }
        for _ in 0..nc {
            draw_c.push(candidate_ms[rng.next_index(nc)]);
        }
        draw_b.sort_by(|a, b| a.total_cmp(b));
        draw_c.sort_by(|a, b| a.total_cmp(b));
        let mb = median_sorted(&draw_b);
        let mc = median_sorted(&draw_c);
        if mb > 0.0 && mc.is_finite() && mb.is_finite() {
            ratios.push(mc / mb);
        }
    }
    if ratios.is_empty() {
        return (1.0, 1.0);
    }
    ratios.sort_by(|a, b| a.total_cmp(b));
    (quantile_sorted(&ratios, 0.025), quantile_sorted(&ratios, 0.975))
}

pub fn compute_spread_metrics(
    sorted_ms: &[f64],
    mean_ms:   f64,
    median_ms: f64,
    stddev_ms: f64,
) -> SpreadMetrics {
    if sorted_ms.is_empty() {
        return SpreadMetrics {
            p95_ms:      0.0,
            cv_pct:      0.0,
            rel_mad_pct: 0.0,
            rel_iqr_pct: 0.0,
            ci_low_ms:   0.0,
            ci_high_ms:  0.0,
            outliers:    0,
            noisy:       false,
            bimodal:     false,
        };
    }
    let p95_ms = quantile_sorted(sorted_ms, 0.95);
    let cv_pct = if mean_ms > 0.0 {
        (stddev_ms / mean_ms) * 100.0
    } else {
        0.0
    };
    let rel_mad_pct = relative_mad_pct(sorted_ms, median_ms);
    let rel_iqr_pct = relative_iqr_pct(sorted_ms, median_ms);
    let (ci_low_ms, ci_high_ms) = bootstrap_median_ci(sorted_ms, DEFAULT_BOOTSTRAP_RESAMPLES);
    let outliers = outlier_count_iqr(sorted_ms);
    let bimodal = is_bimodal(sorted_ms, MAX_RELATIVE_GAP);
    let noisy = cv_pct > MAX_CV_PCT
        || outliers > 0
        || rel_iqr_pct > MAX_RELATIVE_IQR_PCT
        || rel_mad_pct > MAX_RELATIVE_MAD_PCT;

    SpreadMetrics {
        p95_ms,
        cv_pct,
        rel_mad_pct,
        rel_iqr_pct,
        ci_low_ms,
        ci_high_ms,
        outliers,
        noisy,
        bimodal,
    }
}

/// Two-sided `alpha = 0.05` critical value (`t_{0.975, df}`).
/// Rounds `df` down to the nearest table entry so significance is never overstated.
pub fn t_crit_95(df: f64) -> f64 {
    if df < 2.0 {
        12.706
    } else if df < 3.0 {
        4.303
    } else if df < 4.0 {
        3.182
    } else if df < 5.0 {
        2.776
    } else if df < 6.0 {
        2.571
    } else if df < 7.0 {
        2.447
    } else if df < 8.0 {
        2.365
    } else if df < 9.0 {
        2.306
    } else if df < 10.0 {
        2.262
    } else if df < 11.0 {
        2.228
    } else if df < 12.0 {
        2.201
    } else if df < 13.0 {
        2.179
    } else if df < 14.0 {
        2.160
    } else if df < 15.0 {
        2.145
    } else if df < 16.0 {
        2.131
    } else if df < 18.0 {
        2.120
    } else if df < 20.0 {
        2.101
    } else if df < 25.0 {
        2.086
    } else if df < 30.0 {
        2.060
    } else if df < 40.0 {
        2.042
    } else if df < 60.0 {
        2.021
    } else if df < 120.0 {
        2.000
    } else if df < 1000.0 {
        1.980
    } else {
        1.960
    }
}

fn mean_and_sample_var(xs: &[f64]) -> (f64, f64) {
    let n = xs.len() as f64;
    let mean = xs.iter().sum::<f64>() / n;
    if xs.len() < 2 {
        return (mean, 0.0);
    }
    let ss: f64 = xs.iter().map(|&x| (x - mean) * (x - mean)).sum();
    (mean, ss / (n - 1.0))
}

fn pop_stddev(xs: &[f64], mean: f64) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let ss: f64 = xs.iter().map(|&x| (x - mean) * (x - mean)).sum();
    (ss / (xs.len() as f64)).sqrt()
}

/// Lanczos approximation of `ln(Gamma(x))` for positive `x`.
fn ln_gamma(x: f64) -> f64 {
    const COEFFS: [f64; 9] = [
        0.999_999_999_999_809_93,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_13,
        -176.615_029_162_140_59,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_571_6e-6,
        1.505_632_735_149_311_6e-7,
    ];
    if x < 0.5 {
        return (std::f64::consts::PI / (std::f64::consts::PI * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let z = x - 1.0;
    let mut acc = COEFFS[0];
    for (i, &c) in COEFFS.iter().enumerate().skip(1) {
        acc += c / (z + (i as f64));
    }
    let t = z + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (z + 0.5) * t.ln() - t + acc.ln()
}

/// Modified Lentz continued fraction for the regularized incomplete beta function `I_x(a, b)`.
fn betacf(a: f64, b: f64, x: f64) -> f64 {
    const FPMIN: f64 = 1e-300;
    const EPS: f64 = 3e-14;
    const MAX_ITER: usize = 200;

    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < FPMIN {
        d = FPMIN;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=MAX_ITER {
        let mf = m as f64;
        let m2 = 2.0 * mf;
        let aa = mf * (b - mf) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        h *= d * c;

        let aa = -(a + mf) * (qab + mf) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let delta = d * c;
        h *= delta;
        if (delta - 1.0).abs() <= EPS {
            break;
        }
    }
    h
}

/// Regularized incomplete beta function `I_x(a, b)` for `a > 0`, `b > 0`, `x in [0, 1]`.
fn reg_incomplete_beta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let bt = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if !bt.is_finite() {
        return 0.0;
    }
    if x < (a + 1.0) / (a + b + 2.0) {
        bt * betacf(a, b, x) / a
    } else {
        1.0 - bt * betacf(b, a, 1.0 - x) / b
    }
}

/// Exact two-sided Student-t p-value for statistic `t` with `df` degrees of freedom.
/// Returns `None` for non-finite inputs or `df <= 0`.
pub fn student_t_p_value(t: f64, df: f64) -> Option<f64> {
    if !t.is_finite() || !df.is_finite() || df <= 0.0 {
        return None;
    }
    let x = df / (df + t * t);
    let p = reg_incomplete_beta(0.5 * df, 0.5, x);
    if p.is_finite() {
        Some(p.clamp(0.0, 1.0))
    } else {
        None
    }
}

/// Returns `(Some((t, df)), p_value, significant)` when combined variance is positive.
/// Uses the exact two-sided Student-t p-value against `DEFAULT_ALPHA`, falling back to
/// `t_crit_95(df)` only if the p-value is unavailable.
/// When both samples are constant (`v1 + v2 == 0`), returns `(None, None, means_differ)`.
fn welch_test(baseline_ms: &[f64], candidate_ms: &[f64]) -> (Option<(f64, f64)>, Option<f64>, bool) {
    if baseline_ms.len() < 2 || candidate_ms.len() < 2 {
        return (None, None, false);
    }
    let (mb, vb) = mean_and_sample_var(baseline_ms);
    let (mc, vc) = mean_and_sample_var(candidate_ms);
    let nb = baseline_ms.len() as f64;
    let nc = candidate_ms.len() as f64;
    let term_b = vb / nb;
    let term_c = vc / nc;
    let denom_var = term_b + term_c;
    if denom_var <= 0.0 {
        return (None, None, (mc - mb).abs() > 0.0);
    }
    let t = (mc - mb) / denom_var.sqrt();
    let df_denom = (term_b * term_b) / (nb - 1.0) + (term_c * term_c) / (nc - 1.0);
    if df_denom <= 0.0 || !t.is_finite() {
        return (None, None, false);
    }
    let df = (denom_var * denom_var) / df_denom;
    if !df.is_finite() || df < 1.0 {
        return (None, None, false);
    }
    let p_value = student_t_p_value(t, df);
    let sig = match p_value {
        Some(p) => p < DEFAULT_ALPHA,
        None    => t.abs() > t_crit_95(df),
    };
    (Some((t, df)), p_value, sig)
}

pub fn compare_samples(
    name:         &str,
    file:         &str,
    baseline_ns:  &[u64],
    candidate_ns: &[u64],
    cfg:          CompareConfig,
) -> CompareEntry {
    let base_ms: Vec<f64> = {
        let mut v: Vec<f64> = baseline_ns.iter().map(|&ns| (ns as f64) / NS_PER_MS).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v
    };
    let cand_ms: Vec<f64> = {
        let mut v: Vec<f64> = candidate_ns.iter().map(|&ns| (ns as f64) / NS_PER_MS).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v
    };

    let base_mean = if base_ms.is_empty() { 0.0 } else { base_ms.iter().sum::<f64>() / (base_ms.len() as f64) };
    let cand_mean = if cand_ms.is_empty() { 0.0 } else { cand_ms.iter().sum::<f64>() / (cand_ms.len() as f64) };
    let base_med = median_sorted(&base_ms);
    let cand_med = median_sorted(&cand_ms);

    if base_ms.len() < cfg.min_samples || cand_ms.len() < cfg.min_samples {
        return CompareEntry {
            name:                name.to_string(),
            file:                file.to_string(),
            baseline_mean_ms:    base_mean,
            candidate_mean_ms:   cand_mean,
            baseline_median_ms:  base_med,
            candidate_median_ms: cand_med,
            mean_delta_pct:      0.0,
            median_delta_pct:    0.0,
            welch_t:             None,
            welch_df:            None,
            welch_p_value:       None,
            welch_significant:   false,
            ci_ratio_low:        1.0,
            ci_ratio_high:       1.0,
            verdict:             CompareVerdict::Inconclusive,
            reason:              Some(InconclusiveReason::InsufficientSamples),
        };
    }

    if base_mean <= 0.0
        || base_med <= 0.0
        || cand_med <= 0.0
        || !base_mean.is_finite()
        || !cand_mean.is_finite()
    {
        return CompareEntry {
            name:                name.to_string(),
            file:                file.to_string(),
            baseline_mean_ms:    base_mean,
            candidate_mean_ms:   cand_mean,
            baseline_median_ms:  base_med,
            candidate_median_ms: cand_med,
            mean_delta_pct:      0.0,
            median_delta_pct:    0.0,
            welch_t:             None,
            welch_df:            None,
            welch_p_value:       None,
            welch_significant:   false,
            ci_ratio_low:        1.0,
            ci_ratio_high:       1.0,
            verdict:             CompareVerdict::Inconclusive,
            reason:              Some(InconclusiveReason::InvalidSamples),
        };
    }

    let mean_delta_pct = ((cand_mean - base_mean) / base_mean) * 100.0;
    let median_delta_pct = ((cand_med - base_med) / base_med) * 100.0;
    let (ci_ratio_low, ci_ratio_high) = bootstrap_ratio_ci(&base_ms, &cand_ms, cfg.bootstrap_resamples);
    let (welch_pair, welch_p_value, welch_significant) = welch_test(&base_ms, &cand_ms);
    let (welch_t, welch_df) = match welch_pair {
        Some((t, df)) => (Some(t), Some(df)),
        None          => (None, None),
    };

    let base_spread = compute_spread_metrics(&base_ms, base_mean, base_med, pop_stddev(&base_ms, base_mean));
    let cand_spread = compute_spread_metrics(&cand_ms, cand_mean, cand_med, pop_stddev(&cand_ms, cand_mean));
    let noisy = base_spread.noisy || cand_spread.noisy;
    let bimodal = base_spread.bimodal || cand_spread.bimodal;

    let reg_floor = cfg.max_regression_pct.max(cfg.min_effect_pct);
    let (verdict, reason) = if mean_delta_pct > reg_floor && median_delta_pct > reg_floor {
        if welch_significant && ci_ratio_low > 1.0 {
            (CompareVerdict::Regressed, None)
        } else if noisy {
            (CompareVerdict::Inconclusive, Some(InconclusiveReason::Noisy))
        } else if bimodal {
            (CompareVerdict::Inconclusive, Some(InconclusiveReason::Bimodal))
        } else {
            (CompareVerdict::Inconclusive, Some(InconclusiveReason::OverlappingCi))
        }
    } else if mean_delta_pct < -cfg.min_effect_pct && median_delta_pct < -cfg.min_effect_pct {
        if welch_significant && ci_ratio_high < 1.0 {
            (CompareVerdict::Improved, None)
        } else if noisy {
            (CompareVerdict::Inconclusive, Some(InconclusiveReason::Noisy))
        } else if bimodal {
            (CompareVerdict::Inconclusive, Some(InconclusiveReason::Bimodal))
        } else {
            (CompareVerdict::Inconclusive, Some(InconclusiveReason::OverlappingCi))
        }
    } else if (mean_delta_pct > reg_floor && median_delta_pct <= 0.0)
        || (median_delta_pct > reg_floor && mean_delta_pct <= 0.0)
    {
        (CompareVerdict::Inconclusive, Some(InconclusiveReason::MeanMedianDisagree))
    } else if noisy && (mean_delta_pct.abs() >= cfg.min_effect_pct || median_delta_pct.abs() >= cfg.min_effect_pct) {
        (CompareVerdict::Inconclusive, Some(InconclusiveReason::Noisy))
    } else if bimodal && (mean_delta_pct.abs() >= cfg.min_effect_pct || median_delta_pct.abs() >= cfg.min_effect_pct) {
        (CompareVerdict::Inconclusive, Some(InconclusiveReason::Bimodal))
    } else {
        (CompareVerdict::Unchanged, None)
    };

    CompareEntry {
        name:                name.to_string(),
        file:                file.to_string(),
        baseline_mean_ms:    base_mean,
        candidate_mean_ms:   cand_mean,
        baseline_median_ms:  base_med,
        candidate_median_ms: cand_med,
        mean_delta_pct,
        median_delta_pct,
        welch_t,
        welch_df,
        welch_p_value,
        welch_significant,
        ci_ratio_low,
        ci_ratio_high,
        verdict,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitmix64_is_deterministic() {
        let mut a = SplitMix64::new(BOOTSTRAP_SEED);
        let mut b = SplitMix64::new(BOOTSTRAP_SEED);
        for _ in 0..8 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn quantiles_mad_iqr_and_outliers_match_expected() {
        let sorted = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert!((median_sorted(&sorted) - 3.0).abs() < 1e-9);
        assert!((quantile_sorted(&sorted, 0.25) - 2.0).abs() < 1e-9);
        assert!((quantile_sorted(&sorted, 0.75) - 4.0).abs() < 1e-9);
        assert!((relative_mad_pct(&sorted, 3.0) - (1.0 / 3.0) * 100.0).abs() < 1e-9);
        assert!((relative_iqr_pct(&sorted, 3.0) - (2.0 / 3.0) * 100.0).abs() < 1e-9);
        assert_eq!(outlier_count_iqr(&sorted), 0);

        let with_outlier = [10.0, 10.1, 10.2, 10.3, 10.4, 25.0];
        assert_eq!(outlier_count_iqr(&with_outlier), 1);
    }

    #[test]
    fn bimodality_detects_two_clusters_only() {
        let unimodal = [10.0, 10.1, 10.2, 10.3, 10.4, 10.5];
        assert!(!is_bimodal(&unimodal, MAX_RELATIVE_GAP));
        let bimodal = [10.0, 10.1, 10.2, 14.0, 14.1, 14.2];
        assert!(is_bimodal(&bimodal, MAX_RELATIVE_GAP));
    }

    #[test]
    fn bootstrap_ci_is_deterministic_and_brackets_median() {
        let samples = [1.0, 1.02, 0.99, 1.01, 1.03, 0.98, 1.0, 1.02];
        let a = bootstrap_median_ci(&samples, 400);
        let b = bootstrap_median_ci(&samples, 400);
        assert_eq!(a, b);
        assert!(a.0 <= 1.015 && a.1 >= 0.995);
    }

    #[test]
    fn t_crit_95_table_steps_down_conservatively() {
        assert!((t_crit_95(1.0) - 12.706).abs() < 1e-6);
        assert!((t_crit_95(10.5) - 2.228).abs() < 1e-6);
        assert!((t_crit_95(30.0) - 2.042).abs() < 1e-6);
        assert!((t_crit_95(1500.0) - 1.960).abs() < 1e-6);
    }

    #[test]
    fn compare_detects_regression_improvement_and_unchanged() {
        let base = [10_000_000, 10_050_000, 9_950_000, 10_020_000, 9_980_000, 10_010_000];
        let slower = [12_000_000, 12_050_000, 11_950_000, 12_020_000, 11_980_000, 12_010_000];
        let faster = [8_000_000, 8_050_000, 7_950_000, 8_020_000, 7_980_000, 8_010_000];
        let cfg = CompareConfig {
            max_regression_pct: 5.0,
            ..CompareConfig::default()
        };

        let reg = compare_samples("work", "a.ubl", &base, &slower, cfg);
        assert_eq!(reg.verdict, CompareVerdict::Regressed);
        assert!(reg.welch_significant);
        assert!(reg.ci_ratio_low > 1.0);

        let imp = compare_samples("work", "a.ubl", &base, &faster, cfg);
        assert_eq!(imp.verdict, CompareVerdict::Improved);
        assert!(imp.ci_ratio_high < 1.0);

        let same = compare_samples("work", "a.ubl", &base, &base, cfg);
        assert_eq!(same.verdict, CompareVerdict::Unchanged);
    }

    #[test]
    fn compare_flags_insufficient_invalid_and_mean_median_disagreement() {
        let cfg = CompareConfig {
            max_regression_pct: 5.0,
            ..CompareConfig::default()
        };

        let short = compare_samples("s", "a.ubl", &[1_000_000; 3], &[2_000_000; 3], cfg);
        assert_eq!(short.verdict, CompareVerdict::Inconclusive);
        assert_eq!(short.reason, Some(InconclusiveReason::InsufficientSamples));

        let zero = compare_samples("z", "a.ubl", &[0; 6], &[1_000_000; 6], cfg);
        assert_eq!(zero.verdict, CompareVerdict::Inconclusive);
        assert_eq!(zero.reason, Some(InconclusiveReason::InvalidSamples));

        // Candidate has lower median (9.9 ms vs 10.0 ms) but one huge spike raising mean > 12 ms.
        let base = [10_000_000; 6];
        let skewed = [9_900_000, 9_900_000, 9_900_000, 9_900_000, 9_900_000, 30_000_000];
        let mixed = compare_samples("m", "a.ubl", &base, &skewed, cfg);
        assert_eq!(mixed.verdict, CompareVerdict::Inconclusive);
        assert_eq!(mixed.reason, Some(InconclusiveReason::MeanMedianDisagree));
    }

    #[test]
    fn student_t_p_value_matches_known_critical_points() {
        assert_eq!(student_t_p_value(f64::NAN, 5.0), None);
        assert_eq!(student_t_p_value(1.0, 0.0), None);
        assert!((student_t_p_value(0.0, 5.0).unwrap() - 1.0).abs() < 1e-12);
        // Exact closed form for df = 2: p = 1 - |t| / sqrt(t^2 + 2)
        let exact_df2 = 1.0 - 2.0 / 6.0_f64.sqrt();
        assert!((student_t_p_value(2.0, 2.0).unwrap() - exact_df2).abs() < 1e-10);
        for &(t, df) in &[
            (12.706_204_736_432_095, 1.0),
            (4.302_652_729_911_275, 2.0),
            (2.228_138_851_964_938_5, 10.0),
            (2.042_272_456_301_237_3, 30.0),
            (1.979_930_405_052_776_8, 120.0),
        ] {
            let p = student_t_p_value(t, df).unwrap();
            assert!((p - 0.05).abs() < 1e-6, "t={t}, df={df}, got p={p}");
        }
        assert!(student_t_p_value(10.0, 10.0).unwrap() < 1e-5);
        assert_eq!(student_t_p_value(1e9, 10.0).unwrap(), 0.0);
    }

    #[test]
    fn abba_schedule_alternates_in_balanced_blocks() {
        assert!(abba_schedule(0).is_empty());
        assert_eq!(
            abba_schedule(2),
            vec![
                AbbaSide::A,
                AbbaSide::B,
                AbbaSide::B,
                AbbaSide::A,
                AbbaSide::A,
                AbbaSide::B,
                AbbaSide::B,
                AbbaSide::A,
            ]
        );
    }
}
