# Rattle (AnTT): what it does, and what is worth taking from it

Status: **provisional notes from reading, not from running.** Written 2026-12-30 from a clone of
https://github.com/anthropics/rattle (commit `3237c1496`). Nothing here was built or run by us.
Notes focus on compiler verification habits, assertion discipline, and runtime engineering inside
`antt/`. Every "adopt" note below is a recommendation for Ubel, not a committed design decision.

## 0. Summary

- **`assert!` vs `debug_assert!` discipline.** `antt/docs/debug-only-checks.md` applies one
  rule: if a false condition in a release build can cause a silent wrong answer or wrong refusal,
  use `assert!`, not `debug_assert!`. A script tracks every `debug_assert!` site in a table so CI
  fails when one is added, removed, or moved without review, and a nightly job runs plain and
  debug-assertion builds side by side.
- **Soundness ledger and mutation screening.** `antt/docs/soundness-ledger.md` records invariants
  alongside the exact test or mutant that fails if each line breaks. This matches Ubel's existing
  interpreter-vs-LLVM parity checks and gives them a place to stay documented.
- **Overflow checks and recursion audits.** `antt/README.md` and `antt/docs/overview.md` require
  `overflow-checks = true` for host builds so wrapping 32-bit counters cannot break invariants.
  `antt/docs/layout.md` tracks `tools/recursion-audit/` to list recursive functions without stack
  budget checks.
- **Per-declaration arena and parallel checking.** `antt/docs/parallelism.md` keeps one global
  arena that stays appendable while workers read published entries, committing results in file
  order so parallel checking matches sequential output identically.
- **What not to copy right now.** Dependent/cubical type theory (`AnTT`), Lean-proved kernel
  translation, and the self-hosted verified x86 backend are outside Ubel's current Phase 4 LLVM
  scope.

## 1. What was read, and what was not

Read: `README.md`; `antt/README.md`; `antt/docs/overview.md` (target and `overflow-checks`
section); `antt/docs/debug-only-checks.md`; `antt/docs/parallelism.md` (parallel admission and
arena choice); `antt/docs/soundness-ledger.md` (invariant entries and comparison table);
`antt/docs/layout.md` (`tools/` entries).

Not read: the `x86-model/` Lean proofs, the full `rattle/` compiler source, or the `mathlib/`
port. Not run: Rattle, AnTT, or any of its test gates.

## 2. Debug-only assertion discipline

`antt/docs/debug-only-checks.md` asks one question about every `debug_assert!`,
`debug_assert_eq!`, `debug_assert_ne!`, and `cfg(debug_assertions)` block:

> If this condition were false in a build without debug assertions, what is the worst that could
> happen?

- If the worst outcome is a silent wrong answer or wrong rejection and no API seals it off, the
  check must be a plain `assert!` that runs in every build.
- Code guarded by `debug_assertions` may read, panic, and keep debug-only state, but must not
  change a verdict, report, or cache record.
- Every remaining debug-only check sits in a markdown table validated by
  `tools/debug-only-places/places.py --check`.
- A nightly dual build runs the corpus once with debug assertions off and once with them on, and
  fails if any verdict differs.

**Mapping to Ubel:** `crates/core/src/sema/` has been audited (only one site existed:
`type_infer.rs` `instantiate_trait_shape`), and it was upgraded from `debug_assert_eq!` to
`assert_eq!` so a generic env mismatch cannot silently mis-substitute type parameters in release
builds. Auditing `crates/ubel_llvm/` stays deferred with the rest of the LLVM track.

## 3. Soundness ledger and planted-fault checks

`antt/docs/soundness-ledger.md` documents each critical invariant (such as sealed constants and
memoization scope) with:

1. What must hold in the code.
2. What exact fault happens if one line is reverted ("with that one line changed, test X passes
   when it should fail").
3. Which test or fixture catches that mutant.

A single ledger beats scattering bug lore across source comments, and matches our own rule in
`docs/DOCUMENTATION_AND_COMMENTING_GUIDELINES.md`.

**Mapping to Ubel:** consider a short `docs/SOUNDNESS_LEDGER.md` when Phase 4 LLVM work covers
more of the language (collections, floats, generics, traits). Record each interpreter-vs-LLVM
divergence, the invariant that prevents it, and the fixture that catches a regression.

## 4. Overflow checks, stack audits, and step limits

Three concrete compiler hygiene details from `antt/`:

- **`overflow-checks = true` in release profiles.** AnTT explicitly notes that hosts linking its
  crates must enable overflow checks in their Cargo profile so wrapping counters cannot silently
  break invariants.
- **Recursion audit.** `antt/docs/layout.md` lists `tools/recursion-audit/` to catch recursive
  compiler functions that skip stack-budget checks, plus an `--edge` check that measures how deep
  a nested input can go before hitting the stack limit. Ubel currently uses a 256 MB worker stack
  via `ubel_stratum::stack::with_big_stack` (`docs/ubel_stratum_cli.md`) because passes walk the
  AST recursively. A lightweight recursion audit would help protect `ubel check` and `ubel build`
  from hostile or deeply generated inputs.
- **Deterministic step accounting.** `antt/docs/slow-checks.md` keeps step counts independent of
  machine speed unless a run hits an OOM or stack limit. Ubel's interpreter now supports
  optional step limits via `Interpreter::set_step_limit` and `--max-steps <N>` on `ubel run`
  and `ubel test`, stopping infinite loops and recursion cleanly. Per-item `--timings` remains
  optional future work.

## 5. Appendable arena for future parallel checking

In `antt/docs/parallelism.md`, AnTT considered giving every declaration its own separate arena
and rejected it because cross-declaration handles would need renumbering or copying. Instead it
kept one global arena that stays appendable while worker threads check ready items, then commits
results in file order up to the first error so parallel runs produce the exact same verdicts,
diagnostics, and output as sequential runs.

**Mapping to Ubel:** `AstArena` is already arena-based. If `ubel check` or `ubel test` later
checks multiple modules or files in parallel, committing results in deterministic input order
preserves reproducible diagnostics without rewriting every AST handle type. (Done in
`ubel_stratum_cli`: `pipeline::compile_file_with_cfg` now lets `run`, `test`, and `bench` lex,
parse, link, and check each file once before execution.)

## 6. What to skip for now

- Full dependent types, cubical path types, and higher inductive types (`AnTT`).
- Formal proof-carrying compilation or a Lean-proved kernel translation.
- Writing a custom verified x86 backend while `crates/ubel_llvm/` is still growing language
  coverage.
