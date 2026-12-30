# Blood: what it does, and what is worth taking from it

Status: **provisional notes from reading, not from running.** Written 2026-12-30 from a clone of
https://github.com/anomalyco/blood (`dev` branch, commit `285ef7a`). Nothing here was built or
measured by us; every number and default comes from Blood's source or README. Every "adopt" note
below is a recommendation tied to our open items (`ubel bench` TB4, `ubel test` framing, future
incremental `ubel check`, and LOW-tier borrow-checker tests), not a committed design decision.

## 0. Summary

- **Benchmarking and regression gates.** `std/perf/stats.blood` and `apps/bbench/` implement
  paired ABBA/BAAB scheduling, deterministic percentile-bootstrap confidence intervals (fixed
  SplitMix64 seed), MAD/IQR noise gates, bimodality detection, an explicit `InconclusiveReason`
  enum, two-sided Welch's t-test, and a `--compare` / `--fail-on-regression` gate that refuses to
  fail on skewed or noisy runs. This directly informs TB4 in `crates/cli`.
- **Safe test output framing.** `compiler/runner/expect_markers.blood` frames assertion failure
  payloads with ASCII RS/US sentinels (`\x1e` / `\x1f`) and length-framed hex so stray stderr
  bytes cannot corrupt machine-readable test reports.
- **Query and cache invariants.** `docs/invariants.md` enforces one canonical owner per phase,
  full 256-bit length-framed and variant-tagged cache keys with no `stat` metadata, no ambient
  filesystem or env reads inside `Stage<R>`, and a single host-config struct so untracked env
  vars cannot alter verdicts.
- **Ownership test matrix.** `compiler/own/` splits ownership tests by hazard (closure capture,
  reborrow, loop source, match move, param storage escape, scope escape, thread crossing, fuzz)
  and gives a concrete checklist for hardening Ubel's LOW-tier CFG borrow checker.
- **What not to copy right now.** Linux-only PMU counters, CPU pinning, epoch locks, and a full
  query-engine rewrite are premature while Phase 4 LLVM bring-up is in flight.

## 1. What was read, and what was not

Read: `README.md`; `docs/invariants.md` (canonical owners and PR review checklist);
`apps/bbench/README.md`; `std/perf/stats.blood` (constants, `InconclusiveReason`, `PerfVerdict`,
`VerdictConfig`, function signatures); `compiler/runner/bench.blood` (constants and exported
entry points); `compiler/runner/expect_markers.blood` (framing constants and hex decoding);
directory listings of `compiler/own/`, `compiler/query/`, and `compiler/runner/`.

Not read: the full body of `apps/bbench/welch.blood`, `compiler/store_v2/`, the LLVM/native
emitter, or the `pkg/` libraries. Not run: Blood, `bbench`, or any Blood test suite.

## 2. Benchmarking and statistical judging (TB4)

Blood splits statistics from process execution:

- **Fixed-seed bootstrap.** `std/perf/stats.blood` seeds its percentile bootstrap with
  `BOOTSTRAP_SEED = 0xb100_d000_5eed_7777u64`, defaults to `bootstrap_resamples = 2000`,
  `confidence_permille = 950` (95% two-sided CI), `min_effect_permille = 20` (2% indifference band),
  and `min_samples = 6`. A fixed seed guarantees that CI and local runs produce the exact same
  interval on identical sample vectors.
- **Explicit inconclusive reasons.** Instead of printing a bare ratio or forcing a pass/fail
  call, `InconclusiveReason` names the cause: `InsufficientSamples`, `InvalidSamples`,
  `OverlappingCi`, `BelowThreshold`, `Noisy`, or `Bimodal`.
- **Noise and bimodality gates.** Defaults flag `IQR / median > 0.10` (`max_relative_iqr`) and
  `MAD / median > 0.08` (`max_relative_mad`), plus `max_relative_gap = 0.10` for two separated
  clusters. In `apps/bbench/README.md`, `CV > 10%` or any sample beyond `Q3 + 3 * IQR` marks a
  run `NOISY`.
- **Paired scheduling and adaptive batching.** `build_abba_schedule` interleaves rounds
  (`A, B, B, A`) to cancel thermal and host drift. `compiler/runner/bench.blood` uses
  `BENCH_DEFAULT_SAMPLES = 15`, `BENCH_DEFAULT_WARMUP_BATCHES = 3`,
  `BENCH_DEFAULT_TARGET_BATCH_NS = 5_000_000` (5 ms target batch), and
  `BENCH_MAX_BATCH_ITERS = 16_777_216`.
- **Conservative regression gating.** `bbench --compare <baseline.json> --fail-on-regression <pct>`
  exits `1` only when a slowdown reaches `p < 0.05` on Welch's t-test, both mean and median deltas
  agree that the candidate is slower, and the delta exceeds `pct%`. Disagreement between mean and
  median prints `mixed / inconclusive` and does not fail CI.
- **Exports.** `bbench` outputs terminal tables, `--markdown <path>`, and `--json <path>`
  (`bbench.v1`).

**Mapping to Ubel (TB4):**

| Blood idea | Ubel status | Action |
| --- | --- | --- |
| Fixed-seed SplitMix64 bootstrap CI | Added in TB4 (`services/bench_stats.rs`) | Done for `ubel bench` |
| `InconclusiveReason` + noise/bimodality flags | Added in TB4 (`services/bench_stats.rs`) | Done (`p95`, `cv`, `rel_mad`, `rel_iqr`, `outliers`, `noisy`, `bimodal`) |
| `--save-baseline`, `--compare`, `--fail-on-regression`, `--markdown` | Added in TB4 (`commands/bench.rs`) | Done using pure `std` + `serde_json` |
| Exact Student-t p-value | Added in TB6 (`services/bench_stats.rs`) | Lanczos + incomplete beta `student_t_p_value(t, df)` drives `welch_p_value` and `alpha = 0.05` decisions |
| Adaptive batch sizing inside `Bencher` | Added in TB5 (`value.rs`, `eval/mod.rs`, `bench_runner.rs`) | Supports `--auto-batch`, `--target-sample-us`, `b.batch_size(n)`, `b.bytes(n)`, and `b.elements(n)` |
| ABBA interleaved scheduling across two binaries | Added in TB6 (`bench_stats.rs`, `bench_runner.rs`, `commands/bench.rs`) | Supports `--abba-a`, `--abba-b`, `--abba-a-arg`, `--abba-b-arg`, `--abba-rounds`, and `--abba-warmup` |
| Linux PMU counters (`--hw`), `--pin`, `--max-load`, `--lock` | Skip for now | Platform-specific and unnecessary for interpreter-first benchmarks |

## 3. Framed test-runner assertion output

In `compiler/runner/expect_markers.blood`, assertion failures emit a lead sentinel
(`\x1eBLOOD_EXPECT_BEGIN\x1e`) followed by `\x1eBLOOD_EXPECT_V2\x1f` and a length-framed
hex payload (`<got-len>\x1f<got-hex>\x1f<want-len>\x1f<want-hex>\x1e`), capped at
`EXPECT_DIFF_MAX_INPUT_BYTES = 262_144`.

Why this matters: if a test writes an unterminated line to stderr before failing an assertion,
plain line parsing can glue user text onto the failure header. Length-framed hex stops arbitrary
bytes from breaking structured diffs or `--json` reports.

**Mapping to Ubel:** adopt this pattern later if `ubel test` starts running child processes for
native (`ubel build`) tests, where stdout/stderr belong to the compiled binary instead of the
in-process interpreter.

## 4. Architecture and cache invariants

`docs/invariants.md` keeps a short closed table mapping each concern (lex/parse, query stage,
digests, store WAL, env reads, paths, FS locks, CLI) to one owning module, paired with a six-item
PR checklist. Rules worth borrowing for Ubel when module caching or incremental `ubel check` lands:

1. **Full 256-bit framed cache keys.** Every field is length-framed and variant-tagged; never
   concatenate raw strings or put filesystem `stat` metadata into shared keys.
2. **No ambient reads inside a query stage.** File contents and file absence both flow through a
   single read recorder into the cache key so newly created sibling files invalidate cached checks.
3. **One host-config owner for env vars.** Every env var that changes output or verdicts goes
   through one module (similar to `UBEL_WORKERS` in `crates/cli/src/commands/run.rs`), never
   scattered `std::env::var` calls across passes.

## 5. Ownership test categories

`compiler/own/` contains focused test files covering hazards that single-feature fixtures often
miss:

- `closure_capture_held_tests.blood` and `closure_remap_tests.blood`
- `reborrow_rebind_tests.blood` and `copy_view_move_tests.blood`
- `loop_source_tests.blood` and `loops_linear_tests.blood`
- `match_move_enum_tests.blood` and `pat_view_sibling_tests.blood`
- `param_storage_escape_tests.blood`, `scope_escape_tests.blood`, `scope_frame_trap_tests.blood`
- `thread_crossing_tests.blood` and `static_mut_tests.blood`
- `own_fuzz_tests.blood`

**Mapping to Ubel:** use this list as a coverage audit when adding tests for Ubel's LOW-tier CFG
borrow checker (`crates/core/src/sema/cfg.rs` and related passes). Every category maps cleanly to
a pair of `ok_*` and `err_*` `.ubl` fixtures per `docs/TESTING_RULES.md`.
