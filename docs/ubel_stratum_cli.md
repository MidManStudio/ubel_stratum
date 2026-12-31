# ubel_stratum_cli

## Overview

`crates/cli` builds the `ubel` binary, the command-line front end for
Ubel Stratum. It is a stub in the sense that only four commands exist, but
the layout is the final one and the commands are real.

It is modeled on the `mdix` CLI in DixScript-Rust (`mdix-cli`), which uses
the same shape: a clap derive command tree in `main.rs`, one file per
subcommand under `commands/`, shared logic under `services/`, and terminal
and JSON presentation under `output/`.

**What was taken from `mdix-cli`:** `clap` 4 with derive, `colored` for
terminal output, `serde` and `serde_json` for `--json`, the global flags
`--verbose`, `--quiet`, `--json` and `--no-color`, a `GlobalOpts` struct
passed to every command, a `CliError` enum, `run(args, &global) -> i32`
returning the exit code, and `assert_cmd` plus `predicates` plus `tempfile`
for tests that spawn the real binary.

**What was left out for now:** `clap_complete` (shell completions), `toml`,
`anyhow`, `indicatif`, `dirs`, `rand`, `uuid`, `base64`. `mdix-cli` needs
them for conversion, encryption, keys and a config file; nothing in Ubel
needs them yet.

## Modules

### `main.rs`

The `Cli` struct (global flags) and the `Commands` enum. Adding a command
means one variant here, one file under `commands/`, and one match arm. The
whole command runs inside `ubel_stratum::stack::with_big_stack`, a thread with
a 256 MB stack: every pass walks the tree recursively, and the default stack of
a main thread is 8 MB, which a chain of about 500 operators exhausted in a
debug build (see `PARSER_RULES.md`, section 5.14).

### `commands/mod.rs`

`GlobalOpts`, `CliError`, `handle_error`, and the exit codes: `0` success,
`1` the file has diagnostics or the program failed at runtime, `2` the
command could not be carried out (missing or unreadable file).

### `commands/check.rs`

`ubel check <file>`. Lexes, parses and type-checks without running.
Diagnostics render through the compiler's own `render_all`, the same
renderer `examples/diagnose.rs` uses, so the text matches everywhere. With
`--json` the output is one object: `file`, `ok`, `stage` (`lex`, `parse`,
`sema`, `clean`), `diagnostics` (each with `code`, `message`, `line`,
`column`, `suggestion`), and `elapsed_ms`.

### `commands/run.rs`

`ubel run <file>`. Runs the same check, refuses to run a file that fails it,
then runs `main` through the interpreter. A failed check is reported exactly
as `check` reports it (`check::report` is shared).

`--workers N` sets the number of worker threads for a program that spawns tasks (`Task.spawn`). A task that waits does not count against it: extra workers start for the tasks queued behind it (AS5f).
Without the flag the `UBEL_WORKERS` environment variable is read, and without that the runtime
uses the logical cores minus one, at least one. `resolve_workers` settles it: the flag wins even
when the variable is not a number, an empty or blank variable is unset, the value is trimmed, zero
is a count (the program then has no workers and `Task.spawn` says so), and a variable that is not a
number is a usage error (exit code 2) that names `UBEL_WORKERS` and the value. A program that never
spawns ignores the setting. The flag belongs to `run` alone.

### `commands/build.rs`

`ubel build <file> [-o PATH] [--cc PATH] [-O 0|1|2|3|s] [--keep-temps] [-- CLANG_ARGS]`. Runs the same check as `check`
and `run` (a failed check is reported by `check::report`, so the diagnostics and the `--json` object are the same),
then calls `ubel_llvm::driver::build`: it emits LLVM IR, writes it with the embedded C runtime to a private temporary
directory and makes one `clang` call (version 15 or newer; `--cc` or `$UBEL_CC` choose one). The default output is the
file name without its extension, in the current directory, and the command refuses to write over the source file. The
LLVM backend handles a subset of the language: what it cannot do yet is refused with a located `not supported yet`
message.

Exit codes follow the rest of the CLI: `0` built; `1` the program has diagnostics, the backend refuses it, or clang
fails on it; `2` the build could not be carried out (no usable clang, an output directory that does not exist, a bad
option). `--verbose` shows the compiler and the full command, `--quiet` prints nothing on success, `--keep-temps` keeps
the IR and the runtime files and prints where they are. With `--json` the object has `file`, `ok`, `stage` (`build`,
or `emit` when the backend refused the program), `output`, `compiler`, `command`, `error` and `elapsed_ms`. The backend
itself is described in `LLVM_POC.md` ("Building an executable"); for Android see `ANDROID_TERMUX.md`.

### `tests/build_tests.rs`

End-to-end tests of `ubel build`, in the style of `cli_tests.rs`. The ones that need a real clang skip themselves, with a
message, when none is installed, unless `UBEL_REQUIRE_CC=1` is set. The others always run: a program with diagnostics,
one the backend refuses, a compiler that is not there, the guard against writing over the source, and usage errors.

### `commands/bench.rs`

`ubel bench <file>...` discovers and runs `@bench` functions (plain zero-param and TB3
`fn(b: Bencher)` forms). Flags added in TB4: `--save-baseline <PATH>`, `--compare <PATH>`,
`--fail-on-regression <PCT>` (requires `--compare`), `--min-effect <PCT>` (default `1.0`), and
`--markdown <PATH>`. Flags added in TB5: `--auto-batch` (targets `100` us per sample) and
`--target-sample-us <US>` (must be `>= 1`), paired with `Bencher.batch_size(n)`, `Bencher.bytes(n)`,
and `Bencher.elements(n)`. Flags added in TB6: `--abba-a <BIN>`, `--abba-b <BIN>`,
`--abba-a-arg <ARG>`, `--abba-b-arg <ARG>`, `--abba-rounds <N>` (default `3`), and
`--abba-warmup <N>` (default `1`) for interleaved `A, B, B, A` comparison across two executables
with exact Student-t p-values (`p=...` in text and `p-value` in Markdown). Exit code `1` triggers on diagnostics, failed benchmarks, or a statistically
significant regression exceeding `--fail-on-regression`; usage and baseline I/O errors exit `2`.

### `services/bench_runner.rs`

Runs each non-ignored `@bench` inside a fresh `Interpreter`, summarizes sample timings, reads and
writes `schema_version = 1` baseline JSON files containing raw `samples_ns`, matches baseline
entries by `(name, file)` with fallback to `name`, attaches optional byte/element throughput,
formats `batch=N` and throughput rates, and renders Markdown summary tables including `Batch` and
`Throughput` columns. In `iter_with_setup` batching, setup inputs are generated outside the timed
window before running the batch.

### `services/bench_stats.rs`

Pure deterministic statistics helpers adapted from `docs/BLOOD_STUDY.md`: fixed-seed SplitMix64
bootstrap (`0xb100_d000_5eed_7777`, 2,000 resamples) for 95% median and ratio confidence
intervals, `p95`, `CV%`, relative MAD/IQR, `3 * IQR` extreme-outlier counts, bimodality checks,
explicit `InconclusiveReason` labels, and two-sided Welch's t-test. TB6 added a pure-`std` `student_t_p_value(t, df)` (Lanczos
`ln_gamma` plus modified Lentz incomplete beta) exposed as `CompareEntry.welch_p_value` and used
for `alpha = 0.05` significance, while keeping `t_crit_95(df)` as a fallback and helper. TB6 also
added `AbbaSide` and `abba_schedule(rounds)` for drift-balanced `A, B, B, A` comparisons.

### `tests/bench_cmd_tests.rs`

End-to-end tests for `ubel bench`, covering plain and tuned `@bench`, static isolation, ignored
`main`, `--list`/`--filter`/`--exact`/`--json`, diagnostic codes `TEST-006`..`TEST-008`, TB3
`Bencher`/`black_box`, and TB4 `--save-baseline`, `--compare`, `--fail-on-regression`,
`--markdown`, and flag validation.

External study notes feeding this work and future hardening live in `docs/BLOOD_STUDY.md` and
`docs/RATTLE_STUDY.md`.

### `commands/debug_tokens.rs`

`ubel debug-tokens <file>`. Prints the token stream with `line:column`.
Marked `[DEBUG]` in its help; the format is not stable. Mirrors
`mdix debug-tokens`.

### `services/pipeline.rs`

`check_file`, `check_file_with_cfg`, and `run_file`. Checking and running go
through `ubel_stratum_rd::modules::{check_project_with_cfg, compile_project}`,
which load summoned modules and filter `@cfg(build.test)` before linking.
`check_file` passes `build_test = false`; `test_runner.rs` passes
`build_test = true` via `check_file_with_cfg` and `compile_project_with_cfg`.
`run_file` then re-parses and runs sema again to obtain
`SemaContext::int_literal_types`, and passes it to
`Interpreter::set_int_literal_types` before `run_program`. Without it the
interpreter cannot know that `let x: u8 = 5` holds a `u8`.
`run_file_with(path, workers)` is `run_file` with a worker count handed to
`Interpreter::set_worker_count` before `run_program`; `run_file` calls it with `None`.

### `services/file_io.rs`, `output/printer.rs`, `output/json_output.rs`

Reading a source file (mapping `NotFound` to its own error), colored
one-line output helpers, and pretty JSON on stdout.

**Added subcommands:** `debug-ast` and `debug-symbols` share the single-pass
`pipeline::compile_file_with_cfg` path and support `--json` and `--verbose`. `ubel run` and
`ubel test` also accept `--max-steps <N>` (`>= 1`) to cap interpreter execution.

**Still planned, in the order `mdix-cli` suggests:** `fmt` (blocked on a formatter existing),
pretty-printed.

### Shared `@cfg` Flags (`commands/cfg_args.rs`)

All subcommands that compile source (`check`, `run`, `build`, `test`, `bench`,
`debug-ast`, and `debug-symbols`) flatten `CfgArgs`:

- `--profile NAME` (default `debug`)
- `--debug-assertions true|false` (defaults to `true` for `debug`, `false` otherwise)
- `--panic abort|unwind` (default `abort`)
- `--target TRIPLE` (host target only until LLVM cross-compilation lands)
- `--cpu MODEL` (`baseline`, `native`, or concrete model name)
- `--check-cfg SPEC` (repeatable: `KEY`, `KEY=V1,V2`, `KEY=int`, `feature=A,B`, `feature.A`)
- `--feature NAME` and `--features A,B` (repeatable; must be declared with `--check-cfg`)
- `--cfg SPEC` (repeatable: `KEY` or `KEY=VALUE`; must be declared with `--check-cfg`)

Invalid CLI specs or non-host targets exit with code `2`. Source `CFG-001`
through `CFG-007` errors exit with code `1`. `CFG-008` warnings for
`target.triple` are printed to stderr (and included under `warnings` in
`--json`) without failing the exit code.

## CI and Workflows

`crates/cli` is a workspace member but not a default member, so a bare
`cargo build` or `cargo test` skips it and `cargo test --workspace`, which
`ci-check.yml` runs, includes it. Build it directly with
`cargo build -p ubel_stratum_cli`; the binary is `target/<profile>/ubel`.

`crates/ubel_llvm` (the LLVM backend, which `ubel build` calls) is a member too, so `cargo test --workspace` also runs its
tests: they build native programs when a clang 15 or newer is installed and skip themselves when none is. The workspace
release profile is LTO with one codegen unit; a build on a small machine can switch that off with
`CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`.

`ubel-publish.yml` tests `ubel_stratum` and `ubel_stratum_rd` only and does
not touch this crate.

`mdix-cli` declares `rust-version = "1.85"`. This crate declares none: CI
uses stable, and the dependency versions are whatever the resolver picks.

## Fixes and Problems

### `services/pipeline.rs`

- Fixed: `pipeline::compile_file_with_cfg` runs `compile_project_with_cfg`
  once into a caller-owned `AstArena`, so `run`, `test`, and `bench` no longer
  lex, parse, or run sema twice after a clean check.

### Verification environment

- The crate was built and tested in a sandbox limited to rustc 1.75, where
  four transitive dependencies had to be pinned to older releases that do not
  require newer compilers (`assert_cmd` 2.0.16, plus the ones listed in
  `docs/ubel_stratum_lsp.md`). The pins live only in that sandbox's lockfile.
  CI uses stable and needs none of them.
