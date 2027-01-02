# LLVM proof of concept

Status: **Stage 0 and Stage 1A measured on CI (five runs). Stage 1B (emit IR from Ubel source): slices 1 and 2 (scalars, plain structs with per-tier allocation) verified on CI on x86_64 and aarch64; slice 3 (edge structs and references) is on master and slice 4 (enums and `match`) is in this change, both verified locally only so far. The plan from here is in `docs/LLVM_ROADMAP.md`. A browser-playground feasibility check is recorded below.**

> **Everything in this document is provisional.** This is a proof of concept. The
> numbers come from a hand-written runtime on two shared CI runners, the designs
> (closure ABI, scannable arenas, copy-out, arena lifecycle) are proposals, and none
> of it has been compared against mature implementations yet. Memory-management
> and cross-tier questions like these need proper research and benchmarking before
> any of them becomes a language or compiler contract. See "Validation still to do".

Everything lives in `crates/ubel_llvm/`. The C runtime and IR benchmarks depend on
nothing else. The emitter crate (`ubel_llvm`) is its own workspace root and depends on
the core and parser crates by path, read-only, so it cannot interfere with work in
`core`, `sema` or `rd_parser`.

## Why this exists

The interpreter cannot say anything about the memory tiers. It runs HIGH, MID and LOW
on the same reference-counted values, and `with arena` blocks are validated but never
allocate. Before building a real backend, the PoC measures what each tier costs as
native code, how the tiers behave at their boundaries, and whether Ubel source can be
lowered to IR that behaves like the interpreter.

| stage | what | status |
|---|---|---|
| 0 | the three tiers in isolation, hand-written IR | measured on CI (runs #1, #3, #4) |
| 1A | how the tiers talk to each other, hand-written IR | measured on CI (runs #3, #4) |
| 1B | emit IR from Ubel source, compare with the interpreter | slices 1 and 2 verified on CI (15, then 21, then 22 of 22 on both runners); slice 3, edge structs, 27 of 27 locally, not yet run on CI; slice 4, enums and `match`, 36 of 36 locally, not yet run on CI |

## Stage 0: the three tiers in isolation

The same workloads are written three times in hand-written LLVM IR, once per tier, in
the shape a tier-aware backend would emit. Every tier must produce the same checksum.

| tier | allocation strategy in this PoC |
|---|---|
| HIGH | calls into a stop-the-world, non-moving mark-sweep GC (`runtime/ubel_rt.c`) |
| MID | arena create, inlined bump-pointer allocation, destroy |
| LOW | direct `malloc` / `free`, freed explicitly |

Workloads: `churn` (temporary lists that die every frame), `churn+live` (the same churn
while a 6.4 MB list stays live, which makes GC marking cost visible), `tree`
(AST-style build, walk, drop), `arith` (no allocation, a sanity baseline).

```
crates/ubel_llvm/runtime/ubel_rt.h        API of the three allocation strategies and the print helpers
crates/ubel_llvm/runtime/ubel_rt.c        GC (size-class spans, tri-colour mark-sweep) and arenas
crates/ubel_llvm/runtime/ubel_main.c      main() for programs emitted by Stage 1B
crates/ubel_llvm/bench/tiers.ll           Stage 0 workloads, hand-written LLVM IR
crates/ubel_llvm/bench/boundaries.ll      Stage 1A: tier-to-tier calls and data, hand-written LLVM IR
crates/ubel_llvm/harness/bench_main.c     timing, checksum checks, markdown report, --require-gc
crates/ubel_llvm/scripts/run_bench.sh     build and run the benchmarks (also --selftest)
crates/ubel_llvm/Cargo.toml, src/         Stage 1B: the emitter crate (ubel_llvm)
crates/ubel_llvm/examples/*.ubl           Stage 1B test programs
crates/ubel_llvm/scripts/run_equiv.sh     Stage 1B: native build against the interpreter
crates/ubel_llvm/scripts/run_wasm_demo.sh Feasibility demo: emitted IR compiled to wasm32 and run in Node
crates/ubel_llvm/wasm/wasm_rt.c, run.js   freestanding wasm runtime and the Node host for that demo
```

## Running it

```
bash crates/ubel_llvm/scripts/run_bench.sh --selftest   # correctness first
bash crates/ubel_llvm/scripts/run_bench.sh              # Stage 0 and 1A benchmarks
bash crates/ubel_llvm/scripts/run_bench.sh --iters 9 --only tree
bash crates/ubel_llvm/scripts/run_bench.sh --only xing  # Stage 1A only (xing-lifecycle, xing-callback, xing-iter, xing-low)
bash crates/ubel_llvm/scripts/run_equiv.sh              # Stage 1B: emitter against the interpreter
bash crates/ubel_llvm/scripts/run_wasm_demo.sh          # emitted IR as WebAssembly, run in Node (needs wasm32 clang, wasm-ld, node)
```

The benchmarks need clang 15 or newer (opaque pointers). `EXTRA_FLAGS=-m32` and
`CLANG=clang-18` are supported. The Stage 1B script also needs cargo, because the
emitter is a Rust crate. On Termux: `pkg install clang`.

**Stress mode.** `UBEL_GC_STRESS=N` makes the runtime collect before every N-th allocation (`1` = before every
one; `ubel_gc_set_stress(N)` does the same from C). It is implemented by holding the trigger at zero, so a
normal run pays nothing for it. Anything that only a register or a half-built object holds, a missing
pointer-mask bit or a mis-sized object is then damaged at the very next allocation instead of whenever the
heap fills. `GC_STRESS=1 bash crates/ubel_llvm/scripts/run_equiv.sh` runs every compiled example that way
(the per-run timeout becomes `STRESS_TIMEOUT`, default 300 s; the runtime tests do not get it, they
count collections themselves). Slow: the allocation-heavy examples take 10 to 80 times longer.

**Run `--selftest` once on every new target before trusting its timings.** It forces a
collection every 16 KiB and fails unless all tiers agree, the collector really ran,
and it kept a known live list alive. The report also prints a note when HIGH did zero
collections.

On GitHub: the "Ubel LLVM PoC" workflow runs the self-test and the benchmarks on x86_64
and aarch64 runners and writes tables to the job summary. The optimized IR is uploaded
as an artifact.

## Results

### Run #1: GitHub runners, clang 18.1.3, 7 timed runs per tier, scale 1

Minimum time in ms (the median was within about 3% of the minimum everywhere). Ratio is
tier time divided by HIGH time, so below 1.00 is faster than HIGH.

| runner | benchmark | HIGH (GC) | MID (arena) | LOW (malloc/free) | MID / HIGH | LOW / HIGH |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | churn | 48.70 | 10.45 | 58.99 | 0.21 | 1.21 |
| x86_64 | churn+live | 115.13 | 11.02 | 62.15 | 0.10 | 0.54 |
| x86_64 | tree | 47.01 | 17.36 | 72.53 | 0.37 | 1.54 |
| aarch64 | churn | 45.17 | 15.63 | 63.93 | 0.35 | 1.42 |
| aarch64 | churn+live | 98.42 | 16.56 | 67.49 | 0.17 | 0.69 |
| aarch64 | tree | 43.03 | 15.43 | 73.31 | 0.36 | 1.70 |

### Run #3: same runners, 15 timed runs per tier, scale 1

Commit 18fccb2, CI run number 3.

| runner | benchmark | HIGH (GC) | MID (arena) | LOW (malloc/free) | MID / HIGH | LOW / HIGH |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | churn | 29.46 | 6.32 | 29.27 | 0.21 | 0.99 |
| x86_64 | churn+live | 75.59 | 6.65 | 31.28 | 0.09 | 0.41 |
| x86_64 | tree | 24.77 | 8.05 | 38.37 | 0.33 | 1.55 |
| aarch64 | churn | 44.82 | 15.63 | 63.83 | 0.35 | 1.42 |
| aarch64 | churn+live | 97.87 | 16.52 | 67.56 | 0.17 | 0.69 |
| aarch64 | tree | 42.92 | 15.55 | 72.90 | 0.36 | 1.70 |

GC activity in the fastest HIGH run of run #3:

| runner | benchmark | collections | GC time (ms) | share of run | max pause (ms) | live at last GC |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | churn | 30 | 0.20 | 0.7% | 0.018 | 5 KiB |
| x86_64 | churn+live | 21 | 44.34 | 58.7% | 2.173 | 6265 KiB |
| x86_64 | tree | 24 | 0.08 | 0.3% | 0.005 | 7 KiB |
| aarch64 | churn | 30 | 0.24 | 0.5% | 0.014 | 5 KiB |
| aarch64 | churn+live | 21 | 50.79 | 51.9% | 2.481 | 6265 KiB |
| aarch64 | tree | 24 | 0.15 | 0.4% | 0.007 | 3 KiB |

### Run #4: same runners, 15 timed runs per tier, scale 1

Commit 22b0865, CI run number 4 of the benchmark workflow.

| runner | benchmark | HIGH (GC) | MID (arena) | LOW (malloc/free) | MID / HIGH | LOW / HIGH |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | churn | 41.27 | 8.73 | 48.38 | 0.21 | 1.17 |
| x86_64 | churn+live | 99.08 | 9.36 | 51.49 | 0.09 | 0.52 |
| x86_64 | tree | 37.54 | 13.94 | 56.28 | 0.37 | 1.50 |
| aarch64 | churn | 44.82 | 15.62 | 63.99 | 0.35 | 1.43 |
| aarch64 | churn+live | 98.38 | 16.65 | 67.65 | 0.17 | 0.69 |
| aarch64 | tree | 41.80 | 14.83 | 72.06 | 0.35 | 1.72 |

GC activity in run #4, `churn+live`: 21 collections, 55.91 ms of GC (56.4% of the run) and
a 2.72 ms maximum pause on x86_64; 51.27 ms (52.1%) and 2.49 ms on aarch64.

**Runner variance, from three runs.** The aarch64 runner is stable: `churn` HIGH was 45.17,
44.82 and 44.82 ms across runs #1, #3 and #4. The x86_64 runner is not: the same workload
took 48.70, 29.46 and 41.27 ms, a 65% spread, so the x86 pool is probably not uniform
hardware (not verified; later reports print the CPU model so this can be checked). Ratios
mostly held, with one exception: `churn` LOW/HIGH on x86 was 1.21, 0.99 and 1.17, so the
parity seen in run #3 was an outlier on faster hardware. Compare tiers within one run, run
more than once, and treat small ratios as hardware-dependent.


### Run #5: same runners, after the struct slices

Commit 0d5079d, CI run number 5 of the benchmark workflow, the first with the host CPU
printed (x86_64: AMD EPYC 7763; aarch64: Neoverse-N2). The runtime's only change since run #4
is an attribute that exempts the stack scan from ASan instrumentation, which cannot change
code built without a sanitizer, and the benchmark programs are the same hand-written IR.

| runner | benchmark | HIGH (GC) | MID (arena) | LOW (malloc/free) | MID / HIGH | LOW / HIGH |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | churn | 50.35 | 10.18 | 80.55 | 0.20 | 1.60 |
| x86_64 | churn+live | 116.75 | 10.89 | 80.97 | 0.09 | 0.69 |
| x86_64 | tree | 47.89 | 17.18 | 82.81 | 0.36 | 1.73 |
| aarch64 | churn | 44.75 | 15.62 | 63.87 | 0.35 | 1.43 |
| aarch64 | churn+live | 98.63 | 16.53 | 67.36 | 0.17 | 0.68 |
| aarch64 | tree | 41.83 | 14.65 | 71.81 | 0.35 | 1.72 |

- aarch64 reproduces run #4 in every ratio (0.35, 0.17, 0.35 and 1.43, 0.69, 1.72 before; 0.35,
  0.17, 0.35 and 1.43, 0.68, 1.72 now).
- x86_64 MID / HIGH matches run #4 (0.20, 0.09, 0.36 now; 0.21, 0.09, 0.37 before). **LOW did
  not:** LOW / HIGH on `churn` is 1.60 now against 1.17, and on `tree` 1.73 against 1.50.
  Compared with run #4, LOW's absolute time is 66% higher on `churn` (80.55 against 48.38 ms)
  while HIGH's is 22% higher and MID's 17%. That is larger than the earlier LOW/HIGH spread on
  x86 (0.99 to 1.21). It is not explained; it fits the already-noted x86 pool variance, and one
  more x86 run with the CPU printed would show whether it follows the host.
- GC activity on `churn+live`: x86_64 63.06 ms (54.0% of the run), 3.085 ms maximum pause;
  aarch64 51.36 ms (52.1%), 2.500 ms. Inside the earlier ranges.
- Boundaries: crossing cost 11 ns per depth-4 tree on x86 and 10 ns on aarch64 (the depth-9
  figures, 83 ns and -74 ns, are inside the known noise of about +/-50 ns); copy-out 13.0 to
  13.5 ns per node on x86 (earlier range was 6 to 11, same caveat as above) and 10.5 to 11.1 on
  aarch64; MID first beats HIGH and LOW at 2 objects per arena on both; the hazard demo still
  loses live results with a plain arena (253 collections) and passes with a scannable one.

### What the numbers say (both runs, both architectures)

- **MID is the clear win for bulk temporary data.** 2.7x to 11x faster than HIGH and
  4x to 6x faster than LOW on every workload. Allocation is a bump of about 1.5 to 5 ns
  and freeing the whole arena costs almost nothing.
- **HIGH versus LOW depends on how much data is live, and on the hardware.** With little
  live data (`churn`, `tree`) HIGH ranges from parity with `malloc`/`free` to 1.7x faster
  (most runs 1.2x or better): garbage costs almost nothing to collect (GC is under 1% of the run) while `free` pays
  per object. With a 6.4 MB live set (`churn+live`) the order flips and `malloc`/`free`
  is 1.4x to 2.4x faster than HIGH.
- **HIGH's cost has two parts.** The allocation path itself is about 7 to 14 ns per
  object against about 1.5 to 5 ns for a bump allocation (HIGH's figure moves with the x86
  hardware). On top of that, marking the
  live set costs about 10 to 15 ns per live list node on every collection, and with a
  6.4 MB live set that was 52% to 59% of the run in all five runs. Collections are paced by the live size
  (GOGC=100 style), so the cost scales with live data times the number of collections.
- **Pause.** One stop-the-world collection of the 6.4 MB live list took about 2.2 to
  3.1 ms. A linked list is the worst case for tracing (every step is a dependent load),
  so that is a pessimistic per-node figure, but it does grow with the live heap.

### What they do not say

- No concurrency. A concurrent collector would move marking off the mutator thread,
  shrinking pauses and wall time, at the price of write barriers that are not measured
  here. Stage 0 says nothing about Go-style pause behaviour.
- One thread, one object size (32 bytes), and a list-shaped live set. Trees and arrays
  mark differently.
- LOW is glibc `malloc`. A pool or a different allocator would change LOW.
- Roots are conservative; a global is a root only if its memory is registered (`ubel_gc_add_root`). The GC is a first cut and has not
  been tuned; its allocation fast path in particular has room to improve.
- Two shared CI runners with the variance noted above. Absolute times are not comparable
  between runners or between targets (a `Node` is 32 bytes on 64-bit and 28 on 32-bit).
- Hand-written IR models the tiers. It is not code generated from Ubel source, so it
  shows what the memory strategies could cost, not what the compiler produces.

## Stage 1A: how the tiers talk to each other

Stage 0 measured each tier alone. Stage 1A is about the boundaries: what the generated
code has to do when one tier calls another or hands it data. It is hand-written IR
(`bench/boundaries.ll`), modelled on `examples/arena_demo/ast_builder.ubl`, because that
real example needs strings, closures, enums with payloads and `match`, which an emitter
will not cover for a while. The IR is what an emitter would have to produce.

### How each direction of the call matrix lowers

| call | rule (tier-model.md) | what the IR does | what keeps it safe |
|---|---|---|---|
| HIGH to MID | allowed | a plain call; the MID function creates its own arena (`with arena` is create ... destroy, and destroy must run on every exit path, including `return`) | GC values passed in stay reachable from the caller's frame |
| HIGH to LOW | allowed | a plain call, pointers into GC objects passed as borrows | the collector never moves objects, and the caller's frame keeps them alive |
| MID to LOW | allowed | a plain call, arena memory passed as a pointer | same; LOW code allocates nothing and calls no other tier, so no collection can start while it runs |
| MID to HIGH | only through a function-typed parameter | one indirect call through the closure's code pointer | the closure object is a GC object held by the MID frame; arena pointers handed to HIGH are outside the GC heap and ignored by the collector |
| LOW to HIGH or MID | never | no code emitted | enforced by sema |

The calls themselves cost nothing extra in this PoC: every tier uses the same calling
convention and the same data layouts, and a reference's tier exists only in the type
checker. What a boundary costs is the setup around it: arena lifecycle, the indirect
call, GC allocation of results, and copying.

### Closure ABI (proposal)

A closure is a GC object whose first word is the code pointer and whose remaining words
are the captured variables. The code takes the closure object itself as a hidden first
argument: `ptr code(ptr closure, ptr argument)`. A callback is then one indirect call,
and captured state is reachable with no extra allocation. This is a decision the backend
still has to confirm against real Ubel closures (capture layout, generics, callbacks that
outlive their scope, statically known calls); the PoC only shows it works across the
boundary, including captured GC data, while collections run inside the callback.

Update (A7): the non-capturing case is implemented as proposed, except that the object is a
static constant rather than a GC object, because there are no captured values to hold. The
capturing case is implemented too (A7b): the object is allocated where the closure is written,
in the arena inside `with arena` and in the GC heap in a HIGH function, and holds the code
pointer and a copy of each captured int or bool, 8 bytes apiece.

### Safety across the boundary

- **GC pointers on MID and LOW frames are safe.** Stack and register scanning is
  conservative, so a GC pointer held by a MID or LOW frame keeps its object alive without
  any registration step.
- **The hidden-root hazard is real and reproduced on CI.** A plain arena is invisible to
  the collector. If its contents are the only reference to a GC object (the iterator
  pattern in tier-model.md keeps `List<R>` results, GC-owned, in MID-side storage), the
  collector frees live results. With a collection every 16 KiB the plain-arena variant
  returned a wrong answer on both runners, 64-bit and 32-bit builds alike. Two fixes
  work and are implemented: keep results in a GC-owned list, or make the arena
  **scannable** (`ubel_arena_create_scan`), which makes every collection treat its
  contents as a conservative root range.
- **The other direction is already guarded by sema.** The escape checks reject arena
  references returned, assigned to outer bindings, stored in struct fields or captured by
  closures. The hazard here is the opposite one, GC references stored inside arena
  memory, which those checks do not cover.
- **Open design questions, not decided:** whether arena-resident containers may hold GC
  references at all (the tier-model iterator pattern implies yes); whether the compiler
  should pick the arena kind statically (scannable when any type stored in it can hold a GC
  reference, plain otherwise); and whether root registration, handles or an ownership
  restriction would do better than scanning whole arenas. These are not mutually
  exclusive and need research before one is chosen.
- **Owned results are deep copies.** Data built in an arena that must outlive it
  (`to_owned()`) is copied into the GC heap. `xcb_copyout` does this and then reads the
  copy after the arena is destroyed and its chunk reused.
- **For a concurrent collector later:** every pointer store into a GC object (child links,
  closure creation, list links) is a write-barrier site, and a GC pointer stored into a
  scannable arena needs the same treatment.

### Results (run #3, 15 runs, commit 18fccb2)

**Arena lifecycle.** ns per object when a fixed 2,000,000 objects are allocated in groups
of N per arena. HIGH just allocates, MID creates, fills and destroys an arena per group,
LOW mallocs and frees.

| N | x86 HIGH | x86 MID | x86 LOW | arm HIGH | arm MID | arm LOW |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 6.8 | 7.5 | 5.2 | 10.5 | 16.0 | 11.5 |
| 2 | 6.8 | 4.2 | 5.0 | 10.6 | 9.1 | 11.5 |
| 4 | 6.8 | 2.5 | 5.0 | 10.8 | 6.7 | 12.0 |
| 8 | 6.8 | 1.9 | 5.5 | 11.1 | 5.6 | 13.8 |
| 16 | 7.2 | 1.6 | 6.2 | 11.1 | 4.7 | 15.2 |
| 32 | 7.2 | 1.6 | 7.1 | 11.2 | 4.4 | 15.8 |
| 64 | 7.3 | 1.5 | 7.2 | 11.2 | 4.2 | 15.9 |
| 256 | 7.3 | 1.7 | 7.3 | 11.2 | 4.0 | 15.9 |
| 1024 | 7.3 | 1.6 | 7.4 | 11.1 | 3.9 | 16.1 |

MID beats HIGH and LOW from 2 objects per arena on both architectures, in both runs. At N = 1
an arena costs more than just allocating (1.10x to 1.26x HIGH on x86, 1.52x to 1.57x on
aarch64). The fixed cost of one arena is roughly the N = 1 time minus the steady state:
6 to 11 ns on x86 (it moved between runs with the hardware) and 12 ns on aarch64. Run #4
measured 12.8, 6.5, 3.8, 2.7 and 2.4 ns per MID object at N = 1, 2, 4, 8 and 16 on x86,
with the same shape on aarch64.

**Callback and copy-out.** Per repetition, a binary expression tree is built and
evaluated. `callback`: HIGH calls MID, MID builds the tree in an arena and calls a HIGH
closure with a pointer into it; the closure evaluates it and returns a GC-owned result.
`copy-out`: the closure deep-copies the tree into the GC heap, the arena is destroyed,
and HIGH evaluates the copy. The other three do the whole job in one tier. ns per tree.

| runner | tree | callback | copy-out | MID only | HIGH only | LOW only |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | depth 4 (31 nodes) | 91 | 284 | 81 | 223 | 281 |
| x86_64 | depth 9 (1023 nodes) | 2696 | 9070 | 2764 | 7516 | 9432 |
| aarch64 | depth 4 (31 nodes) | 155 | 469 | 142 | 381 | 535 |
| aarch64 | depth 9 (1023 nodes) | 4323 | 15785 | 4305 | 12780 | 18714 |

- **Crossing cost (callback minus MID only), over runs #3 and #4:** 10 ns at depth 4 on
  both architectures in both runs (13 ns once on aarch64), and 15 to 18 ns at depth 9 where
  it was positive. Depth 9 also produced -68 ns and -44 ns, which is noise: about +/-50 ns is
  the floor of this benchmark at that size, so the true crossing cost there is below what it
  can resolve. These figures include the closure's work (an indirect call, a counter update
  and a GC allocation of the result), not just the call.
- **The callback is cheap compared with doing the job in one tier:** 2.4x to 3.0x faster
  than building the tree in the GC heap.
- **Owned results cost real work.** Copy-out is 6 to 10 ns per node copied on x86 (it moved
  with the hardware) and 10.5 to 11.2 on aarch64, and arena build plus copy-out is 1.2x to
  1.3x slower than building straight in the GC heap in every run. If the whole result has to be GC-owned anyway, the
  arena buys nothing here; it pays when the callback reads and returns something small.
- The callback variant allocates only a 16-byte result per tree, so it never reached a
  collection at the default trigger. GC behaviour inside callbacks is exercised by
  copy-out, the iterator pattern and the self-test.

**Iterator pattern** (50,000 items, a HIGH closure turns each arena item into a GC-owned
result and allocates garbage, so collections happen while the MID frame is live):

| runner | results kept in | time (ms) | ns/item | GC time (ms) | max pause (ms) | correct |
|---|---|---:|---:|---:|---:|---|
| x86_64 | scannable arena array | 1.62 | 32 | 0.44 | 0.261 | yes |
| x86_64 | GC-owned list | 2.25 | 45 | 0.75 | 0.498 | yes |
| aarch64 | scannable arena array | 2.85 | 57 | 0.90 | 0.518 | yes |
| aarch64 | GC-owned list | 3.51 | 70 | 1.05 | 0.690 | yes |

The scannable arena array was 18% to 28% faster here than a GC-owned list across runs #3 and
#4 (run #4: 2.53 against 3.29 ms on x86, 2.86 against 3.50 ms on aarch64), because the list
costs an extra GC allocation per item. That is one workload with a small arena;
scanning cost grows with arena size, so it does not mean scannable arenas are the answer.

**Hazard demo** (20,000 items, a collection every 16 KiB of GC allocation), identical on
both runners in both runs: the plain arena array returned a **wrong** result (253 collections, live
results freed); the scannable arena returned the correct result (53 collections). The
collection counts differ because collections are paced by live size, and the plain arena
hides its live data from the collector.

**Calls into LOW** (32-word buffer sum): HIGH to LOW 2.99 ns, MID to LOW 3.07 ns, inlined
baseline 3.00 ns on x86 in run #3, and 4.19, 4.18 and 3.81 ns in run #4; 7.00, 7.01 and
6.82 ns on aarch64. The call boundary costs between 0 and 0.4 ns, which is not measurable
against a few ns of work, but this is a small function with no allocation, so it
says nothing yet about larger functions, indirect calls or cross-module optimization.

## Stage 1B: emitting IR from Ubel source

`crates/ubel_llvm` is also a Rust crate, `ubel_llvm`. It runs the real front end (lexer,
recursive-descent parser, semantic analysis), so a program sema rejects never reaches the
emitter, then lowers a deliberately small subset to textual LLVM IR. Textual IR keeps
libLLVM out of the Cargo build; clang assembles it.

```
cargo build --release --manifest-path crates/ubel_llvm/Cargo.toml
ubel-llvm emit   prog.ubl -o prog.ll   # IR
ubel-llvm interp prog.ubl              # the interpreter, for comparison
ubel-llvm check  prog.ubl              # front end only
ubel-llvm build  prog.ubl -o prog      # a native executable (needs clang 15 or newer)
```

### Building an executable

`ubel-llvm build prog.ubl -o prog` is the whole route from Ubel source to a native executable (M1a of
`LLVM_BACKEND_STATUS.md`; provisional). It is `ubel_llvm::driver::build` underneath, so the `ubel` command line can
call the same code later (M1b).

1. `compile` runs the front end and the emitter. A program that is wrong, or that uses something the emitter does not
   support yet, stops here with the located messages, before any compiler is looked for.
2. The IR and the C runtime (`runtime/*.c` and `runtime/*.h`, embedded in the crate with `include_str!`) are written to
   a private temporary directory (mode 0700, `ubel-build-<pid>-...` under `$TMPDIR` or `/tmp`).
3. One clang invocation assembles the IR, compiles the runtime and links: `clang -O2 [flags] -Wno-override-module
   -I DIR DIR/program.ll DIR/ubel_rt.c DIR/ubel_main.c -o prog`, the line `run_equiv.sh` uses. The runtime is compiled
   again on every build; there is no cache. One measurement, example 19 on the sandbox machine: about 0.5 s at `-O2`
   and 0.2 s at `-O0`.
4. The temporary directory is removed again, also when the build fails.

Options: `-o PATH` (default: the file name without its extension, in the current directory; refused when that is the
source file itself), `--cc PATH`, `-O0 -O1 -O2 -O3 -Os` (default `-O2`), `--keep-temps` (keep the directory and print
where it is), `-v` (print the compiler and the full command), and `-- FLAGS` (everything after goes to clang, for
example `-m32` or a sanitizer flag). Exit status 0, 1 on any error, 2 on a usage error. On success it prints one line,
`built <path>`, to stderr.

The compiler is found like this: `--cc`, else `$UBEL_CC`, else the first of `clang-18`, `clang-17`, `clang-16`,
`clang-15` and `clang` on the PATH that runs and says `clang version N` with N at least 15. Apple's clang numbers its
versions differently and is not held to the minimum. A compiler that was named is never replaced by another one;
during the automatic search an unusable candidate is skipped, and the first problem is reported if nothing works.

The Unicode tables are the one runtime file the driver does not take from `runtime/`: `build.rs` generates them on every
build from the standard library of the toolchain that compiles the crate (`scripts/gen_unicode.rs`, included as a
module), and the driver embeds that output from `OUT_DIR`. A program built with `ubel build` therefore agrees with
`ubel run` on `to_upper`, `to_lower` and `trim` whatever Rust is installed. It costs about a second, and only when the
toolchain or the generator changes. If the generator fails, the build does not: it falls back to the committed
`runtime/ubel_unicode.h` with a cargo warning, and the unit test `unicode_tables_are_those_of_this_toolchain` fails
unless that header happens to be the right version. The committed header stays for the scripts that compile the C
runtime directly (`run_equiv.sh`, `run_bench.sh`, the collector harness).

Tested (`crates/ubel_llvm/tests/build.rs`, and the unit tests in `src/driver.rs`): eight programs, among them the
target program, built through the driver and equal to the interpreter; a program that fails at run time (a build that
works, a native exit status 1); the front end and emitter errors arriving before the compiler is looked for; a missing
compiler, a missing output directory, a clang failure with its message and command; flags reaching clang; the
temporary directory removed, kept on request and private; the whole command line including the refusal to overwrite
the source; and the compiler search order, checked with fake compilers. Since M2a the examples were also built and compared with clang 15.0.7, 19.1.1 and 20.1.2 (all
passed, as with 18.1.3), and on emulated 32-bit ARM and aarch64 Linux (see `ANDROID_TERMUX.md`). **Not tested:**
Windows (the `.exe` suffix and the `.exe` search are written and never run), macOS, Termux itself and Android's libc,
a clang newer than 20, and any CI run. Android: `ANDROID_TERMUX.md`.

`ubel build prog.ubl` (M1b) is the same thing through the main command line: `crates/cli/src/commands/build.rs` runs the
CLI's own check first, so the diagnostics look like `ubel check`'s, and then calls `ubel_llvm::driver::build`. `ubel_llvm`
is a member of the main workspace since M1b (the CLI depends on it, and `cargo test --workspace` runs its tests); build
the emitter binary with `cargo build --release -p ubel_llvm`, which puts it in `target/release/ubel-llvm`. The suite
scripts ask for a plain release profile (no LTO, 16 codegen units), because the workspace's own is slow to build; set
`CARGO_PROFILE_RELEASE_LTO` and `CARGO_PROFILE_RELEASE_CODEGEN_UNITS` yourself to override that.

### What the subset covers

Top-level functions with `int`, `bool` and `void` parameters and results; `@tier`
annotations (including `@tier(low) { ... }` blocks); `let`, `:=`, assignment and compound
assignment, shadowing in nested scopes; arithmetic, comparison, bitwise and short-circuit
logical operators; `if` / `elif` / `else` as statements and as expressions; `while`,
`loop`, `for i in a .. b` and `a ..= b`, `break`, `continue`, `return`, implicit return;
calls between functions; `println` and `print` of ints, bools, string literals and
interpolated strings; and `with arena(size) { ... }`.

**Integers and `assert` (M2a, provisional).** Besides `int` (64-bit and signed; `long`, `i64` and `isize` are the same
type for the emitter), the fixed-width integers `i8 i16 i32` and `u8 u16 u32 u64` work wherever `int` does: locals,
parameters, results, struct fields, enum payloads, closure parameters, captures and results. The other spellings map as
sema maps them: `byte` is `i8`, `ubyte` is `u8`, `uint` is `u32`, `ulong` is `u64`; `usize` and `isize` are `u64` and `i64` for sema and the interpreter and follow the pointer width in native code (docs/FFI_DESIGN.md, D16, step 4a). Sema gives each
literal its width (`int_literal_types`, or a suffix such as `250u8`). Every one is a plain LLVM integer; the signedness
is in the operation chosen (`sdiv` or `udiv`, `ashr` or `lshr`, `slt` or `ult`, `sext` or `zext`), and arithmetic wraps
(no overflow flags). The rules follow the interpreter's sized path (`sized_int_binop`), checked by examples 33 to 35
over every operator at every width:

- a shift amount is masked to the width (`b & (bits - 1)`), so a shift by the width or by a negative amount is
  defined (LLVM calls it poison, hence the explicit `and`; this also fixes `int`, which was emitted unmasked);
- `MIN / -1` is `MIN` and `MIN % -1` is 0 (LLVM's `sdiv` and `srem` are undefined there and trap on x86, so a divisor
  of -1 is replaced by 1 and the quotient corrected);
- a division or remainder by zero stops the program at every width (exit status 1, message on stderr);
- `-x` wraps for the signed widths; negating an unsigned integer is rejected by sema in the current front end (an
  older one accepted it, and the interpreter panics on it at run time), and the emitter keeps a refusal as a backstop;
- `x as T` between integer types, and from `bool`, follows Rust's `as`: a narrower target truncates, a wider one extends
  by the *source's* signedness, the same width reinterprets. `short` and `ushort` are refused: sema and the interpreter
  both widen them (`short` is `int`, `ushort` is `u32`; `70000 as short` is `70000`), which looks like a placeholder, so
  the emitter does not copy it. Write `i16` or `u16`.

Printing and interpolation widen to 64 bits (sign- or zero-extended); `u64` has its own unsigned helpers
(`ubel_print_u64`, `ubel_u64_len`, `ubel_u64_write`). Not yet: the sized integers as a `for`
range or in a `match` (both are refused with a located message), and `as` to or from `char` or `string`.

`assert(cond)`, `assert(cond, "message")`, `panic()` and `panic("message")` call `ubel_panic`: flush standard output,
print the message to standard error, exit with status 1. Every argument is evaluated first and in order, as the
interpreter does (checked with a message that prints), and a message must be a string; other values are refused, because
the interpreter prints any value. The suite compares standard output and the exit status, not standard error, so the
wording of a panic message is not checked.

**Floating point (M2b, provisional).** `double` (`f64`) and `float` (`f32`) work wherever `int` does: locals, parameters,
results, struct fields, enum payloads, closure captures, arenas and the collector (a float is not a pointer, so a double
whose bits look like an address keeps nothing alive). A literal such as `1.5` is a `double`, and `1.5f` is a `float`: the
lexer rounds it to f32 and the interpreter holds that same f32, which the emitter reads (`1e999` is infinity). Sema allows
no mixing of `int`, `float` and `double` in arithmetic (`x * 2` with a `double` `x` is a type error), so the emitter never
promotes. Supported: `+ - * / %`, unary minus, the six comparisons, `as`, printing and interpolation, and the builtins
`sqrt floor ceil abs min max`. The rules, each checked against the interpreter by examples 38 to 43:

- Arithmetic is plain IEEE (`fadd fsub fmul fdiv frem`). The interpreter computes a `float` operation in f64 and rounds
  the result to f32; that is the same value as an f32 instruction gives (f64 has more than twice the 24 bits, so the double
  rounding cannot change `+ - * /` or `%`), so the emitter uses f32 instructions.
- A zero divisor, `-0.0` too, stops the program (exit status 1) like the interpreter: `1.0 / 0.0` is a panic there, not
  infinity. A NaN divisor does not. Infinities and NaN still arise: `1e308 * 10.0`, `inf - inf`, `sqrt(-1.0)`.
- `==` is false for NaN and `!=` true (`fcmp oeq` and `une`), the ordering comparisons are false when either side is NaN,
  and `-0.0 == 0.0`.
- `as`: an integer becomes the nearest float (`sitofp`, or `uitofp` from an unsigned type); a float becomes an integer by
  *saturating*, as Rust's `as` does (too large is the maximum, too small the minimum, NaN is 0): `llvm.fptosi.sat` and
  `llvm.fptoui.sat`; `double` and `float` convert by rounding or widening. `bool` to float (the interpreter panics) and
  anything to or from `char` or `string` are refused.
- **Printing is Rust's `{}`**: the shortest digits that read back as the same number, never an exponent (`1e21` is
  `1000000000000000000000`, `1e-7` is `0.0000001`), `1.0` is `1`, `-0.0` is `-0`, and `NaN`, `inf`, `-inf` (a NaN has no
  sign). `runtime/ubel_float.h` is a port of the algorithm Rust itself uses (Dragon, `flt2dec::strategy::dragon::
  format_shortest`, with its decoder, estimator, `round_up` and a fixed-size bignum), not a `printf` and `strtod`
  shortcut: the shortest correctly *rounded* string is not always the shortest string inside the rounding interval, which
  is asymmetric at a power of two. `scripts/float_diff.sh` compares it with `format!("{}")` of the Rust toolchain over
  1.6 million values (every power of two and of ten and their neighbours, integers, short decimals, specials, random bit
  patterns): no difference, also in a run of 17 million and under ASan and UBSan, and the same corpus comes out of Rust
  1.75 and 1.85. Hand mutants of the port were caught, except one in the carry of `round_up` for a run of trailing nines,
  which no test reaches (8 million round-ups, none with trailing nines; Rust's own source calls that case very hard to
  satisfy). Format specifiers (`{x:.2}`) are still refused.
- `sqrt`, `floor` and `ceil` of a `double` or `float` give the same type, of an `int` a `double` (the interpreter
  converts); `abs` of a float is a float (`llvm.fabs`), of an `int` an `int` (it wraps at `MIN`); `min(a, b)` is `a` when
  `a <= b`, else `b`, and `max(a, b)` is `a` when `a >= b`, else `b`, which is the interpreter's rule, so a NaN argument
  and the two zeros behave the same. That is why they are a compare and a select and not `llvm.minnum`, which the core's
  builtin table suggests and whose NaN and zero results differ. The sized integers, and two arguments of different types
  (the interpreter promotes and returns one of the originals), are refused.
- The clang command line ends with the libraries `@link` asked for and then `-lm` (`frem` and some intrinsics are calls into the math library); the `--` arguments stand after the sources (docs/FFI_DESIGN.md, D23). On 32-bit x86 clang
  uses the x87 FPU unless told otherwise, which computes in extended precision and can differ in the last digit:
  `run_equiv.sh` adds `-msse2 -mfpmath=sse` for `-m32`; the driver does not add it by itself, so pass it after `--` when
  building for 32-bit x86. ARM and x86-64 use IEEE single and double directly.

**Lists (M3a, provisional).** `List<T>` works for a `T` that is a number type, `bool`, `string`, a struct, an enum or another
list, and is *specialised per element type* (the owner's decision of 2026-11-10 for the built-in collections: `Ty::List`
carries an index into a table of element types, so `List<int>` and `List<Token>` are two types in the emitter, and user
generics wait for M4). Supported: `List.new()`, `xs.push(v)`, `xs.len()`, `xs.is_empty()`, `xs[i]` and `xs[i] = v` (also
`xs[i] += v` and `xs[i].field = v`), lists as locals, parameters, results, struct fields, enum payloads, closure captures and
elements of other lists. The rules, each checked against the interpreter by examples 44 to 48:

- **A list is a reference**, as in the interpreter (`Rc<RefCell<Vec>>`): `let b = a` shares it, so `b.push(x)` is seen
  through `a`. Natively it is a pointer to a GC object `{ i64 len, i64 cap, ptr data }` (`%ubel.list` in the IR, `ubel_list` in
  `ubel_rt.h`) whose `data` is a separate GC array of `cap` elements. The header's collector mask has one bit, for `data`; the
  array is allocated with `ubel_gc_alloc_array` and the element's own pointer mask (1 for a string, struct, enum or list, 0 for
  a number, which the collector then never scans). The array starts at 4 elements and doubles; the old one is left for the
  collector. Creating and growing are calls into the runtime; the length read, the bounds check and the stores are inline.
- **Indexing follows the interpreter:** the index must be an `int`, a negative index counts from the end (`-1` is the last
  element), and anything else outside the list stops the program with exit status 1 (`ubel_trap_index`; the stderr text
  differs from the interpreter's, which is not compared).
- **`List.new()` has no element type of its own.** Sema leaves the type of the call as an unsolved variable (`List<?T8>`) in
  the table the emitter reads, even where the annotation fixes it. So the emitter takes the element type from the *place the
  list goes to*: a `let` annotation, a `return` (the function's result type), an assignment, a struct field, an enum payload, a
  call argument, or a `push` argument. A `List.new()` anywhere else (for example `let xs = List.new()` with no annotation,
  inferred only from later `push` calls) is refused with a message that says so; 9 of the 187 fixtures hit exactly that.
- **Arenas.** A list that sema places in an arena (`&arena List<T>`) is refused (lists live on the GC heap so far). Sema does
  not stop a GC list from being filled with an arena value through `push` (it does through `xs[i] = p`, which is a TIER-004
  error), and the interpreter would hide the resulting dangling pointer, so the emitter refuses to `push` any value that sema
  tags as arena-allocated (`u_list_push_arena`). Creating or growing a list is refused in `@tier(low)` and in `@tier(mid)` code
  outside `with arena`, like building a string.
- **Not yet:** the other list methods (`reverse`, `get`, `set`, `find` and so on), comparing lists (`==` is identity in the
  interpreter), array literals (`[1, 2, 3]`), lists of closures, lists in arenas, and `contains` on lists of structs, enums or
  lists. Each is refused with a located message and has a `u_list_*` example. `for`, `pop`, `first`, `last`, `contains` on
  numbers, bools and strings, and printing came with M3b (next).
- **The self-hosted tokenizer compiles.** `self-hosted/tokenizer/tokenizer.ubl` (a `List<int>` in, a `List<Token>` out, a struct
  with an enum, a string and a `double`, `while` loops) builds natively and equals the interpreter at -O0 and -O2, and under
  ASan and UBSan with a collection forced on every allocation. Example 48 holds a copy of it and a driver `main`.

**Lists, M3b (provisional).** Four more things work, each checked against the interpreter by examples 49 to 53:

- **`for x in xs`** iterates a **copy** of the elements taken when the loop starts, because that is what the interpreter does (it
  iterates a snapshot): a `push` or an element write in the body is not seen by the loop (example 49 prints `1 2 3` for a body
  that writes `xs[1] = 99`). Natively the copy is a GC array from `ubel_list_snapshot` (null for an empty list), held in a stack
  slot that is cleared when the loop ends, so the collector sees it while the loop runs and does not keep it afterwards; string,
  struct and list elements are shared with the list, not copied. `break` and `continue` work; the binding is a plain name (no
  destructuring). The copy is an allocation per loop, so it follows the list rule: refused in `@tier(low)` and in `@tier(mid)`
  outside `with arena` (`u_list_for`). Skipping the copy when the body cannot change the list is an optimization not done here.
- **`xs.contains(v)`** for numbers, bool and strings: a scan with the language's own `==` (floats compare as ordered, so a NaN is
  never found). Structs, enums and lists are refused (`u_list_contains`): the interpreter's equality for those depends on
  `@derive` and user-defined operators, which the emitter does not lower.
- **Printing a list** (`println(xs)`, `print(xs)`, and inside an interpolated string that `println` prints) gives `[a, b, c]` like
  the interpreter's `Display`: strings are not quoted, floats print as Rust's `{}`, lists nest, an empty list is `[]`. Printing
  allocates nothing, so it is allowed in every tier. A list or optional inside a string that is *built* (an interpolated string
  used as a value) is refused for now, and a list of structs or enums cannot be printed (`u_list_print`).
- **`pop`, `first`, `last`** return `T?` (next). `pop` also removes the element, and clears the vacated slot when it is a pointer
  so the collector does not keep the object alive (no output shows that; it is not covered by a test).

**Optionals (M3b, provisional).** Sema types `pop`, `first` and `last` as `T?` (the table in `builtins/instance/list_methods.rs`
says `Elem`, but the checker wraps it, and `p + 1` on the result is a sema error); the interpreter returns `null` for an empty
list. `Ty::Opt(i)` is the emitter's `T?`, with `Emitter::opt_tys[i]` the `T`. **Layout (my choice, not yet the owner's): a pointer,
null for "no value".** For a `T` that is already a pointer (string, struct, enum, list) it is that pointer, so nothing is
allocated. For a number or `bool` it points to a GC box holding the value, so `pop`, `first` and `last` on a number list allocate
(16 bytes, the collector's smallest object), and that is refused in `@tier(low)` and in `@tier(mid)` outside `with arena`
(`u_opt_low`). Because an optional is a pointer, the collector's masks and the closure ABI needed no change. Optionals live in
locals, parameters, results and temporaries only: an optional struct field, enum payload or closure capture, an optional closure,
and a list of optionals are refused (`u_list_pop`, `u_opt_capture`), because the arena-scanning rules for a GC box stored in an
arena object were not worked out. A by-value pair `{ i1, T }` would avoid the allocation but needs those rules; open.

What an optional can do: be written as a type (`int?`, also as a parameter or result); take `null`, a value of its type (wrapped) or
another optional wherever a `let` annotation, a return, an assignment, a call argument or a struct field names the type; be
compared with `==` and `!=` against `null`, against a plain value of its type (false when null) and against another optional of
the same type (equal when both are null or both hold equal values; numbers, bool and strings), as the interpreter's `Value`
equality does; be printed (`null` or the value, also inside a list); be unwrapped by `x or return`, `x or return v`, `x or break`
and `x or continue` (control flow only: `a or 0` is the boolean `or`, not a default); and have a field read through it
(`find(ps, 2).name`), which stops the program with exit status 1 when it is null, like the interpreter (`fail_opt_field`). Refused
with a message: an optional where a plain value is expected (`let v: int = xs.first()`, or an argument of type `int`; sema accepts
it and the interpreter then holds `null` in an `int`; `u_opt_coerce`), any operator but `==` and `!=` on an optional, `match` on
one, optional chaining (`?.`), and a `null` whose optional type is not known where it is written.

**Structs (slice 2).** Plain structs whose fields are `int`, `bool` or another struct:
literals, field reads, field assignment (plain and compound, nested too), and passing and
returning them. A struct value is a pointer, matching the interpreter, where structs have
reference semantics: `let b = a` makes an alias, and a callee that writes a field changes
the caller's struct (probed, not assumed; see the front-end findings below). At most 32
fields per struct, so every object fits the runtime's size limit on 32-bit targets.

**Edge structs and references (slice 3).** `edge struct Name [lifetime L]` is accepted, and a
reference to a struct is the same pointer as the struct value: `&x`, a `&L T` field, a
parameter or result of type `&L T`, and a `[lifetime L]` on a function. The lifetime is
sema's business and is erased here, so edge structs need no layout of their own. A `&L T`
field counts as a pointer field for the collector's mask. Field chains through references
(`call.arg.lhs.value`) work like any other field chain. Refused, by name: `&mut`, an
explicit `*` dereference, a reference to anything but a struct or an enum (`&L int`), optional
references (`&L T?`).

**Enums (slice 4).** Enums with payload-free and tuple-payload variants, constructors
(`Expr.Add(a, b)`, `Color.Red`), and `match` as a statement or an expression. **Provisional
layout:** every enum value is a pointer to an object: an 8-byte tag (the
variant's position in the declaration), then as many 8-byte payload slots as the widest variant has,
so all values of one enum have one size. A pointer payload sits at the start of its slot. The
collector mask depends on the variant (only some slots hold pointers), so it is computed per
variant from the target's layout, like a struct's. Allocation sites follow the struct rule: inside
`with arena` bump allocation, in HIGH the GC heap, elsewhere refused (for a variant with a payload). **A
variant with no payload (E1, provisional) is not allocated at all:** it is a static constant object (its tag
and zeroed slots, `@.enumv.Enum.Variant`) outside the heap, like a string literal, so it is legal in every
tier, including LOW and MID outside an arena, where building an enum value used to be refused, and the
collector ignores pointers to it. Nothing writes into an enum object after it is built, so one object per
variant is shared. Measured once, on a 3,000,000-step loop over a three-variant enum at -O2: 3,000,001
allocations, 48 MB and 11 collections (about 25 ms) before, none of them (about 10 ms) after; that loop is all
construction, so it is a best case. A variant that carries
a discriminant is treated as payload-free (sema validates the value and nothing reads it back).
`match` lowers to a `switch` on the tag; a tag no arm covers traps, so a hole in sema's
exhaustiveness check cannot become undefined behaviour. Patterns supported: `Enum.Variant(a, _)`,
bare payload-free variant names, `_`, and a plain name that binds the whole value. Refused by
name: struct-style variants and patterns, `where` guards, nested patterns, `mut` bindings,
generic enums, printing an enum value and `==` on enums
(the interpreter prints `C.Red` and compares by variant; the emitter does neither yet). At most 31
payload fields per variant. An arm such as `=> return n,` is parsed as a one-statement block (the
parser treats `return`, `break`, `continue` and `fail` as statements), so arm bodies are lowered as
blocks or expressions, and a `match` used as a value skips the arms that leave the function or loop.

**Strings (A6, provisional).** `string` works as a parameter, result, local, struct field and enum
payload type. A string value is a pointer to `{ i64 length, bytes }` (UTF-8, no terminator,
immutable). A literal is a static constant outside the heap, so the collector ignores pointers to it
and nothing ever frees it. `$"..."` builds a string (decision D3b, `docs/ARENA_STRINGS.md`): every
hole is evaluated first, in order; then one object of `8 + length` bytes is allocated where the
literal is written, and the pieces are copied in. Holes may be ints (decimal), bools (`true` or
`false`) or strings; format specifiers are refused. In a HIGH function the object is a GC object with
mask 0, so the collector never scans it. Inside `with arena` it is bump-allocated, but only when sema
tracks arena strings (the D3b sema patch); without that the emitter refuses, because nothing would stop
the string leaving the block. Refused in LOW (nothing there allocates a string) and in MID outside an arena.
`==` and `!=` compare length and then bytes; `<`, `<=`, `>` and `>=` compare bytes in UTF-8 order, like
the interpreter's string comparison (`ubel_str_cmp`; a shorter string that is a prefix of a longer
one comes first, and `"é"`, the bytes C3 A9, comes after every ASCII letter). `a + b` copies both
operands into a new string that is **always allocated in the GC heap**, wherever it is written (rule
S4 of `docs/ARENA_STRINGS.md`: the copy holds no borrow of its operands, so it may leave a `with arena`
block even though an arena string cannot); it is refused in LOW and in MID outside `with arena`, where
GC allocation is not allowed or not decided. `+=` works through the same path. Any other operator on
strings is refused. `println` prints a string value. A string field of a GC
struct or enum is a pointer in the collector mask; a string field of an arena object is safe because
such an arena is created scannable (see "Scannable arenas"). Runtime helpers: `ubel_str_eq`, `ubel_i64_len`, `ubel_i64_write`, `ubel_put`.
`examples/19_strings` mirrors the target's `show` and `apply` and then builds about 20 MB of garbage
strings, so strings held only by a struct field and an enum payload must be kept by the collector. To
check that it can fail, `Ty::Str` was taken out of the pointer mask: the output came back as
`label-71(label-72)` instead of `fn7(v1)` (freed and reused memory). Mutants of `ubel_str_eq` and of
the minus sign in `ubel_i64_len` are caught too.

**String methods (A9, provisional).** The methods that read a string and allocate nothing work: `len` (the
byte length stored in the object, as in the interpreter: `"é".len()` is 2 and `"日本".len()` is 6),
`is_empty`, `contains`, `starts_with` and `ends_with`. They hold no borrow of the string, so they are legal
in every tier and on arena strings, as receiver and as argument; sema needs no change (it checks only the
argument count of a built-in string method, so an arena argument passes). `len` and `is_empty` are inline
loads of the stored length; the other three call `ubel_str_contains`, `ubel_str_starts_with` and
`ubel_str_ends_with`, which work on bytes (a valid UTF-8 needle can only match at a character boundary, so
the answers are the interpreter's). An empty needle is found everywhere and a needle longer than the string
nowhere, as in Rust; `contains` is a plain scan, O(n*m) in the worst case where Rust's search is linear. The
receiver is evaluated before the argument, like the interpreter. Refused: `contains`, `starts_with` and
`ends_with` with an argument that is not a string (sema accepts it and the interpreter answers `false`; the
emitter does not copy that); and the ones that return a list (`chars`, `split`: refused as a value of type
`List<string>`). The methods that build a new string work too (A9c, below). The interpreter has no `find` and no `substring`. Not probed: methods that come from the
prelude traits (such as `lt`); they fall under the catch-all refusal by construction, not by a test.
Checked by `examples/27_string_methods` (byte lengths, empty needles, restarting partial matches, receivers
that are literals, calls, fields, captures and arena strings, a 100,000-byte string, 400,000 allocations),
`rt_gc_test str_helpers` (a table of answers Rust gives, and a string with the rest of the needle right
behind it in memory, so a helper that trusts the needle's length reads past the string and matches) and the
refusal examples `u_string_list` and `u_string_method_arg`.

**String match (A9b, provisional).** `match` on a string works. The arms are string literals (plain or
verbatim), `a | b` of string literals, `_`, and a plain name that binds the string (a catch-all). The tests run
in arm order as a chain of `ubel_str_eq` calls, so the first matching arm wins, as in the interpreter (a
repeated literal, and any arm after a catch-all, never runs); the scrutinee is evaluated once. Matching
allocates nothing, so it works in every tier. The cost is the number of literals times a length compare and,
when the lengths agree, a `memcmp`; there is no hashing and no decision tree. Refused: guards (`where`, as for
enums), `mut` bindings, and any other pattern kind. **When no arm matches, the interpreter does not fail: it
gives a unit value and carries on** (`println(f("c"))` prints an empty line), and sema does not ask for a
catch-all on a string `match`. Native code cannot copy a unit for an `int`, so a `match` used as a value must end
in `_` or a name (refused otherwise, `u_match_string_value`); used as a statement without one, nothing happens
when no arm matches, as in the interpreter. Found: sema rejects a `match` whose scrutinee is an arena string (it
types the literal patterns `&arena string` and reports that they cannot outlive the block), so that case never
reaches the emitter; see `docs/ARENA_STRINGS.md`. Checked by `examples/28_string_match` (literals including the
empty string, non-ASCII and escapes, or-patterns, a repeated literal, a name that binds, strings in and out of
enums, statements with block arms and `return`, scrutinees that are calls, concatenations, interpolations,
fields and captured strings, every tier, long strings, 200,000 matches across many collections) and the
refusal examples `u_enum_string` (now an integer `match`), `u_match_string_guard` and `u_match_string_value`.

**String methods that build a string (A9c, provisional).** `to_upper`, `to_lower`, `trim`, `trim_start`,
`trim_end` and `replace` work. Each calls a runtime helper (`ubel_str_to_upper`, ..., `ubel_str_replace`) that
returns a **new string**, a copy even when nothing changes.
**Where it lives** (decided by the owner, 2026-11-08): in the receiver's own arena when the receiver is an arena
string, otherwise in the GC heap (before that decision it was always a GC copy, rule S4 as for string `+`).
Sema types the result of a method on an arena receiver with the receiver's arena tag (`a.trim().to_upper()` cannot
be returned out of the block; probed), and that tag carries the `ArenaId` of the receiver's arena, so the
emitter allocates in exactly that arena: it learns which arena pointer an `ArenaId` stands for where it allocates
an interpolated string in an arena (sema tags those with the innermost arena at that site), and forgets it when
the block ends. A receiver from an OUTER arena used inside an inner block therefore gets its result in the outer
arena, not the inner one (`examples/32_string_arena`, `nested`: a second inner arena reuses the first one's memory,
so a misplaced result would read as garbage or trip the sanitizers). When the receiver's arena is not one of this
function's open arenas (a borrowed `&arena string` parameter, a closure body) there is no arena pointer to
allocate in, and the result is a GC copy, which is stricter than its type needs, never looser. The helpers take
the arena as a last parameter (`NULL` means the GC heap), and the IR call shows the choice (`ptr %arena.N` or
`ptr null`). The methods are legal in a HIGH function and inside `with arena`, and refused in `@tier(low)` and in
`@tier(mid)` outside `with arena`, in the wording of the `+` refusals.
The semantics are Rust's, because the interpreter calls Rust's own `str::to_uppercase`, `to_lowercase`,
`trim`, `trim_start`, `trim_end` and `replace`: the full Unicode case mappings (`"straße".to_upper()` is
`"STRASSE"`, `"ǅ"` maps to `"Ǆ"` and `"ǆ"`, `"ŉ".to_upper()` is `"ʼN"`, `"İ".to_lower()` is `"i̇"`), the
final-sigma rule (`ΑΣ` lowercases to `ας` but `ΑΣΑ` to `ασα`; the context skips Case_Ignorable characters, so `Α.Σ`
gives `α.ς`), `trim` removes Unicode White_Space (no-break space, U+3000, NEL; not U+200B or U+FEFF), and
`replace` is non-overlapping, left to right, with an empty needle matching at every character boundary
(`"abc".replace("", "-")` is `"-a-b-c-"`). The tables (`ubel_unicode.h`, 53 KB) are **generated** by
`scripts/gen_unicode.rs` from the standard library of the toolchain that runs it: White_Space (10 ranges), the
upper and lower mappings that differ from the identity (1,525 and 1,433 entries, with a 222-code-point pool for
the expansions such as `ß` to `SS`), and the two sets the sigma rule consults. `Cased` and `Case_Ignorable` are
not public on stable Rust, so the generator measures them through `str::to_lowercase`; a character that is both
counts as ignorable, as in Rust's rule, so the table called `cased` holds the cased characters that are not
ignorable, which is all the rule can find after skipping. Lookups are binary searches with an ASCII fast path;
a stray byte that is not valid UTF-8 is passed through unchanged. **The tables follow the toolchain**: the
interpreter uses whatever Unicode version its Rust has (1.75 has 15.0.0, 1.85 and 1.89 have 16.0.0), so the native
tables have to be the same version. Until chat 8 the header was committed (15.0.0) and the first real CI run, on
GitHub's newer Rust, failed example 29 on both runners. Now `build.rs` generates the tables at build time from the
toolchain that compiles the crate, so the product cannot drift, and the committed `runtime/ubel_unicode.h` is only
what the scripts that compile the C runtime directly read. `run_equiv.sh` regenerates that header and
`examples/29_string_unicode.ubl` when its toolchain's version differs (commit the regenerated files to keep
them); without that the example only tests the characters of the version it was generated with, while the tables
are always the toolchain's. The generator was split into functions for `build.rs` and writes byte-identical files:
the same on 1.85 before and after, and on stock 1.75 equal to the committed files. Checked by `examples/29_string_unicode` (generated;
528 `show` and 200 `replace` calls: every code point whose upper or lower mapping is not itself, so every table
entry; the white-space set and look-alikes; the final-sigma rule around both edges of every Cased and
Case_Ignorable range; random strings from a pool of awkward characters; random `replace` calls), by
`examples/30_string_build` (readable cases, chaining, receivers of every kind, closures, an arena, 100 KB strings,
a 100,000-iteration loop across many collections), by `examples/32_string_arena` (all three kinds of arena
receiver; zero GC allocations in the whole program) and by the refusal examples `u_string_value` (repurposed:
LOW), `u_string_build_mid` and `u_string_replace_arg`. `rt_gc_test str_build_arena` (17 tests now) checks that a
helper given an arena leaves the collector's allocation count alone and bumps the arena by the rounded size, and
that one given NULL allocates exactly one GC object. An example may carry `// expect-ir: <text>` and
`// expect-no-ir: <text>` lines, which `run_equiv.sh` checks against the emitted IR; 32 uses them to require that
no building call passes a null arena.

**Scannable arenas (provisional).** A `with arena` block is created with `ubel_arena_create` unless
an object allocated in it has a pointer-typed field (a string, struct, enum or closure: a struct or
enum literal with such a field, or a closure that captures such a value), in which case it is created
with `ubel_arena_create_scan` and the collector treats what was written in it as roots. This is decided
after the block has been emitted, by rewriting the creation call, because it depends on what the block
allocates. The test is on the field's type, not on where the value came from, so it is conservative: an
arena object whose pointers all lead to other objects of the same arena also makes its arena scannable,
which costs a scan of the written bytes at each collection and a registry entry per arena, nothing
else. The runtime scans only the bytes that were written: below `cur` in the current chunk, and the
`used` count recorded in each chunk's header when the arena moved on in the retired ones, so stale
bytes in recycled memory cannot keep garbage alive (they used to: a retired chunk was scanned in
full). Plain arenas stay plain, and are still the fast path for blocks that hold only ints and
bools. `examples/25_arena_scan` has an arena as the only holder of GC strings (in a struct field, in
enum payloads and in a captured variable) while a closure builds hundreds of thousands of garbage
strings of the same size, so a collection runs inside the block and any string the collector did not
keep would come back overwritten; a chain of 64 GC closures, each the only holder of its captured
string, tests the mask. `rt_gc_test arena_scan` checks the scan extent: an object referenced only from
the unwritten tail of a retired chunk is collected, ones referenced from written bytes are kept. Mutants
that scan nothing, that skip the enum or the closure flag, that zero the GC closure mask, and that scan
a retired chunk in full (the old behaviour) are all caught. The struct-site flag is not caught by its
own mutant: the string pointer also sits in a spill slot or callee-saved register of the creating frame,
and the conservative stack scan keeps it alive; the struct and enum sites share `mark_scan` and the
enum site is caught.

**Closures that capture nothing (A7, provisional).** A function type (`fn(int) string`) works as a
parameter, result, local and struct field type, and `fn(v: int) body` is a value of it. A closure is a
pointer to a static object `{ ptr code }` outside the heap: creating one allocates nothing, and the
collector ignores pointers to it. Its body is emitted as its own function whose first, hidden
parameter is the closure object; calling a local of function type loads the code pointer from the
object's first word and calls it indirectly (the Stage 1A proposal, without captured values). The body
is emitted in the tier of the function it is written in, so a closure written in HIGH code allocates in
the GC heap whatever tier calls it, and one written in MID code outside `with arena` is refused if it
allocates. Parameter types must be written (`fn(x) ...` is refused). The result type is sema's when it
resolved; otherwise it is taken from the first value the body returns, because sema records a lambda's
type before an integer literal in the body has been defaulted to `int` (a block body that returns such
a local has an open result type there). Refused by name: calling a closure in a LOW function unless it
was created there (see D2 below); calling one that is not a plain local (read it out of a struct field first); printing or comparing closures. `examples/21_closures` covers two parameters, block bodies, nesting, closures returned and
kept in a struct field, a callback called from MID inside `with arena`, and 100,000 calls whose bodies
build strings while the collector runs. Mutants that reversed the arguments, did not restore the temp
counter or did not restore the enclosing scopes are all caught.

**The tier of a closure (D2, provisional).** A closure has the tier of the function it is created in, and its
body is checked and compiled in that tier (the tier checker walks a lambda under the enclosing function's
tier, so a lambda written in a LOW function cannot call a MID function). The tier matters where a closure
is *called*, and a function type carries no tier, so the tier of what a variable holds is known only when
the variable was bound where the closure was created. The rule, in sema (`TIER-017`,
`LowCallsUnknownClosure`, `tier_check.rs`) and independently in the emitter: **a LOW function may call a
closure only if it is an immutable local bound by `let` straight to a lambda in that function** (or captured
from one that is). A parameter, a `mut` binding, a closure returned by a call (even from a LOW function) and
anything else could belong to a higher tier, so calling it from LOW is refused. MID and HIGH may call any
closure: handing a closure down to a MID function that calls it is the callback pattern, which the target
program is built on, so the rule that a named call may not go up a tier is deliberately not applied to
closures. Only LOW can be checked because only LOW has a premise to protect (it runs nothing that can
allocate or trigger a collection). The conservative parts are real limits: a closure from a LOW function that
returns one cannot be called from LOW, and a tier in function types (so that a MID parameter could say what
it accepts) would be a language change. `examples/26_closure_low` creates and calls closures in LOW
functions; `tests/fixtures/*_closure_tier_*` pin the rule.

**Closures that capture (A7b, provisional; decisions D2 and D5, taken by the project owner on
2026-10-31).** D2: a closure's tier is the tier of the function it is created in; its body is
compiled in that tier, which is how the emitter already worked (see "The tier of a closure" below
for what that means at a call site). D5: a capturing closure's object
lives in the arena of the block it is written in and dies with it. Read as "by site", like a struct
literal: inside `with arena` it is bump allocated in the arena; in a HIGH function, where there is no
arena, it is a GC object (its mask marks the pointer-typed captures). **That second case is my
reading of D5, not something that was stated: confirm or reverse it.** MID outside an arena and LOW are
refused, as for a struct literal. A capture is a copy of the value taken when the closure is created;
the body copies it out of the object at entry (a prologue after the allocas). Captures are found while
the body is emitted: a name that is not a local of the closure but is one of the frame it is written
in becomes a capture. Only a variable that never changes can be captured, so `let mut` variables, `for`
variables and `:=` bindings are refused. Any other value is captured: ints and bools by value, strings,
structs, enums and closures as the pointer (so a captured struct is shared with the variable it came
from, as structs always are), and a captured closure can be called inside the closure that captured it.
A closure object is 8 bytes of code pointer and 8 bytes per capture; the collector's mask of a GC closure
object is worked out in the IR from the target's pointer size (a slot is two words on a 32-bit target), so
one `.ll` is right for both widths, and a closure may capture at most 30 variables. (The first version
hard-coded 64-bit word positions; `25_arena_scan` failed at 32-bit and found it.)
Refused by name as well: a capture from more than one level out (a closure in a closure that uses a
variable of the outer function), and any closure written inside a closure written inside `with arena`
(the inner body does not hold the arena, so there is nowhere to allocate it). Sema needed two fixes
(patch `type_infer.rs`, tests/fixtures `*_arena_closure_*`): a closure written inside `with arena` is
typed `&arena fn(...)` and could not be called at all ("no method `<call>`"), and the error then
panicked the type checker, because the error sentinel reached `apply` and `unify`. The tag still stops
the closure from being returned, assigned outward or passed to a function. `examples/22_closure_capture`
(GC-heap closures, no sema patch needed) and `examples/23_closure_arena` (needs the patch) cover
captured ints and bools, if-expression and block bodies, closures made in a loop, nesting, closures
returned and kept in a struct field, and 300,000 rounds of same-size GC closure objects. Mutants of the
capture offset, the object size, the `mut` check and the collector's pointer mask are all caught (the
last one only after the churn was made the same size as the object it must not free).

Everything else is **refused with a located "not supported yet" error** instead of being
guessed at: collections, generics, struct methods,
`edge struct`, `match`, sized integers and floats; also printing or comparing a struct value. The test suite checks that each refusal names the right
feature, so unsupported code cannot be silently miscompiled.

### Tier lowering so far

Every tier shares one calling convention and data layout, so a cross-tier call is a plain
call; the IR marks it with a comment (`; HIGH -> MID call`) and records each function's
tier. The one tier-specific lowering is the arena block: `with arena(size)` becomes
`ubel_arena_create(size)` and the arena is destroyed on **every way out of the block**:
falling off the end, `return`, `break` and `continue`. The emitter keeps a stack of open
arenas and a depth per loop, so `break` and `continue` destroy only the arenas opened
inside the loop body. The language-level arena size is passed as the runtime arena's
chunk size, and the PoC arena grows; whether the size should be a hard limit is a language
decision still to make. Locals are `alloca` slots and there are no phi nodes; `mem2reg`
turns them into SSA at -O1 and above.

**Struct allocation follows the tier the literal is written in:**

| where the literal is | lowering |
|---|---|
| inside `with arena` (MID) | bump allocation from the innermost open arena, fast path inlined (`@ubel_arena_bump`), `ubel_arena_grow` on a full chunk |
| in a HIGH function | `ubel_gc_alloc(size, ptrmask)`; size and mask come from the target's data layout (`getelementptr null` constants), so one `.ll` is right for 32- and 64-bit |
| in a MID function outside `with arena` | the caller's arena, through a hidden first parameter (decision D10, stage 1, provisional; see the paragraphs under this table) |
| in a LOW function | a slot in the function's stack frame (D32, slice S1; provisional): nothing is allocated, and a LOW function that gives a struct back fills in an object its caller provides (docs/LOW_DESIGN.md) |

**A MID function outside `with arena` (decision D10, stage 1, provisional, chat 10).** The row above no longer refuses. A `@tier(mid)` function that allocates outside any `with arena` of its own, or that calls such a function from there, takes a hidden first parameter `ptr %arena.in`, the arena of its caller. Inside `with arena` a call passes the innermost open arena; outside one, a function passes on the arena it was given, and a call from a place with no arena at all (a HIGH function, `main`) is refused with the callee's name. The parameter is not on the function's own arena stack, so `return`, `break` and `continue` destroy only the arenas the function opened. Which functions take it is found by emitting to a fixed point: `emit_program` runs `emit_pass` with the set found so far and repeats until no function is added, so the emitter itself is the judge of what allocates and there is no second walk over the syntax tree. The caller marks the arena scannable whenever it passes it on, because the callee may store pointers to GC objects in it. Still refused: `main`, the body of a closure (it does not hold the arena), an interpolated string (sema tags it with its arena only inside a lexical `with arena`) and LOW code. Wherever an earlier section here says that something is refused in MID outside `with arena`, read: allowed in a function that takes the caller's arena, except for those cases. Strings built with `+` or a method, lists, `for` over a list and boxed optionals still live in the GC heap, as they do inside `with arena`.

**D1 v2, first step: the escape hole is closed (decision D10, provisional).** Sema now tags the result of a call to such a function with the arena the call is written in, as it already did for the result of a method call, so an arena value can no longer leave its block through one. A function that builds a struct, called inside a nested `with arena` and assigned to a variable declared outside that block, was accepted before this step and is now rejected (TIER-004), as the same escape written as a struct literal in the block always was. Because a struct has reference semantics, such a result crosses a call only as a borrow: a tree built by `make` is lent with `&` (`check(&t)`, which the native backend now allows for enums as well as structs), not passed by value. Not covered yet: a function that returns an optional or a list of such values.

Field expressions are evaluated first, in source order, then the object is allocated and
filled. For a field assignment the object expression is evaluated before the right-hand
side; the interpreter's order for that case was not probed, and the tests do not depend on it.

An arena object that holds a pointer to a GC object is only safe if the collector can see that
pointer. Originally that held by accident: in this emitter a MID function could not
build GC objects (its literals outside an arena are refused), so the only GC pointers it can
store came in as parameters, and the caller's frame still holds them. That stopped being true once
closures could return GC objects into MID code (the Stage 1A hidden-root hazard); it is handled now by
scannable arenas, below.

```
define i64 @ubel_early(i64 %.arg0) {        ; from examples/09_arena_exits.ubl
  %arena.2 = call ptr @ubel_arena_create(i64 1024)
  ...
then2:
  call void @ubel_arena_destroy(ptr %arena.2)   ; destroyed before this early return
  ret i64 %t6
  ...
if.end4:
  call void @ubel_arena_destroy(ptr %arena.2)   ; and on the normal path
  ret i64 %t10
}
```

### How it is checked

`scripts/run_equiv.sh` compiles every program in `examples/` and compares the native build
with the interpreter. Native builds are run at -O0, -O2 and under ASan + UBSan when the
toolchain has them, with `UBEL_CHECK_LEAKS=1`, which fails the run if any arena is still
live at exit. Programs named `u_*` must be refused for the feature they use, and
`fail_*` programs must fail in both the interpreter and the native build with the same
output before the failure.

**CI results** (first run of the emit workflow, commit 22b0865): all 15 pass on both the
x86_64 and the aarch64 runner, with clang 18.1.3 and cargo 1.99.0, and the whole job took
50 seconds. That also confirms the pinned lockfile builds on a current cargo.

Local results for slice 1 (x86_64 sandbox, clang 18, Rust 1.75): all 15 pass, for
64-bit and `-m32` builds. Nine programs are identical to the interpreter on every platform tried (arithmetic,
loops, recursion, short-circuit order, scopes, `if` expressions, interpolation, calls
across all three tiers, and arena cleanup on every exit path), one fails identically
(division by zero), and five unsupported programs are refused for the right reason.

To check that the leak check can fail, the emitter was deliberately broken twice: with
cleanup skipped on `return` the suite went red (1070 arenas left alive), and with
cleanup skipped on `break` and `continue` it went red again (753).

**Slice 2, structs (verified on CI: run #2 at d0d34d5, 21 of 21 on x86_64 and aarch64, ASan+UBSan included, which also confirms the stack-scan exemption works on CI).** 21 programs: twelve runnable (three new),
one failing, eight refusals. All 21 pass on x86_64 64-bit, and all 21 pass as 32-bit i386
binaries (`EXTRA_FLAGS=-m32`; the output is a 32-bit ELF), with the same `.ll` file.
`examples/10_struct_basic` covers aliasing, field writes through a callee, nested structs
and structs from `if` expressions. `examples/11_struct_gc` replaces a three-level chain
over and over while garbage forces collections, so each new object is reachable only through
a field of an older one, and checks a second chain that must survive. `examples/12_struct_arena`
covers arena allocation including chunk growth, early exits after allocating, nested arenas,
and a HIGH struct written through by MID code and read by LOW code. To check that
`11_struct_gc` can fail, the pointer mask was deliberately forced to zero: the program
crashed with a segmentation fault, with and without a lowered collection trigger. The
refusals each name the right feature (struct methods, MID literal outside an arena, LOW
literal, printing a struct).
The wasm demo skips the three allocating examples instead of failing them (10 passed,
3 skipped), because the wasm runtime has no GC and no arena memory.
The harness also guards the target program: the interpreter must run
`examples/arena_demo/ast_builder.ubl` and print `ast_builder.expected` (checked by hand),
and, since A8, the native build runs in the equivalence loop like every example (22 checks in all
when CI run #3 at 0d5079d passed on both runners; the count has grown since). Corrupting the
expected file turns the run red.

**Slice 3, edge structs and references (local only, not yet on CI).** 27 checks: fourteen
runnable programs (two new), one failing, eleven refusals (three new), and the target-program
guard. All 27 pass at 64-bit and as 32-bit binaries. `examples/13_edge_arena` is part 2 of the
target program (the same node shapes, `build_and_eval`, `checksum`) without the callback,
enum and strings, plus early exits after linking nodes in an arena. `examples/14_edge_gc`
builds a Pair and two Leaves per call in the GC heap, returns a `&L Pair`, and replaces a
Holder's field again and again under heavy garbage, so the newest objects are reachable only
through `&L` fields of older ones. To check that `14_edge_gc` can fail, the pointer mask was
deliberately forced to zero: the program crashed with a segmentation fault and printed
nothing (an earlier attempt at this check had a path error and proved nothing; it was redone).
The wasm demo now skips five programs (10 passed). The target program's first refusal moved
from `edge struct` to `enum declarations`.

**Slice 4, enums and `match` (local only, not yet on CI).** 36 checks: seventeen runnable
programs (three new), one failing, seventeen refusals (six new), and the target-program guard.
All 36 pass at 64-bit and as 32-bit binaries; the wasm demo skips eight programs (10 passed).
`examples/15_enum_basic` covers payload-free and payload variants, `match` as a statement and as
an expression (one arm a block), bare variant names, `_`, a name binding the whole value, an
enum in a struct field, a struct in a payload, and a recursive enum evaluated by recursion.
`examples/16_enum_gc` builds a fresh recursive tree every round and stores it in a field of an
older struct under heavy garbage, so the newest tree is reachable only through that field and
through the pointers in its own payloads. `examples/17_enum_arena` builds enums inside `with arena`
and leaves the arena from inside `match` arms with `return`, `break` and `continue`. To check
that `16_enum_gc` can fail, the per-variant pointer masks were forced to zero: the first line of
output still matched, but the surviving tree evaluated to 246 instead of 7 (freed and reused
memory, no crash), so the test catches silent corruption as well as crashes. The target
program compiles now (A7, A8: see "The target program").

### Known differences from the interpreter

**Plain `int` arithmetic in the interpreter (found in M2a; a core bug, not fixed here).** For two `int` values the
interpreter converts both to `f64`, computes, and converts back (`promote_numeric` in `eval_binop`), although
`Value::Int`'s own comment and `PRINT_FORMAT_RULES.md` describe 64-bit wrapping arithmetic. Past 2^53 it loses precision
and on overflow it saturates instead of wrapping. Measured, each line interpreter against native:

| Expression | Interpreter | Native (and the documents) |
|---|---|---|
| `9007199254740993 + 0` | `9007199254740992` | `9007199254740993` |
| `9223372036854775807 + 1` | `9223372036854775807` | `-9223372036854775808` |
| `9223372036854775807 * 2` | `9223372036854775807` | `-2` |
| `9223372036854775806 % 10` | `8` | `6` |
| `-9223372036854775808 / -1` | `9223372036854775807` | `-9223372036854775808` |
| `9007199254740993 > 9007199254740992` | `false` | `true` |

The last row is the worst: in the same program the interpreter says `a > b` is false and `a >= b` and `a != b` are true.
Native is right in every row. The two agree for values below 2^53 that do not overflow, which is all the `int` examples
use. The sized integers do not have the problem (their interpreter path, `sized_int_binop`, is exact and wrapping),
which is why examples 33 to 35 use them for the edge cases. A fix would add an `(Int, Int)` arm with `wrapping_*`
operations in front of `promote_numeric`; it is the owner's file, so this is a suggestion and not a patch.

**`min` and `max` of large `int`s in the interpreter (found in M2b).** The builtins compare through `f64`, like the rest of
the interpreter's `int` arithmetic: `min(9007199254740993, 9007199254740992)` is `9007199254740993` and `max(9007199254740992,
9007199254740993)` is `9007199254740992`, both wrong. Native compares exactly (`icmp`), so those two lines differ; below
2^53 they agree. Same owner-side cause as the table above.

Division by zero stops both with exit status 1, but the messages differ, and so do the messages of `assert` and `panic`
(the suite does not compare standard error). Shifts and `MIN / -1` are defined natively the way the interpreter defines
them for the sized integers (see "Integers and `assert`").

### Findings about the front end

Found while writing the test programs; none is fixed here.

- `0..3` does not parse as a range (`expected identifier after '.'`); `0 .. 3` and
  `0 ..= 3` do.
- Redeclaring a name in the same scope (`let x = x + 10`) is an error; shadowing works only
  in a nested scope.
- In nested `for` loops over range literals, comparing the two loop variables
  (`if q > r`) fails sema with ``type `?T40` doesn't support ordering comparisons``. It
  looks like an inference gap in loop-variable types.
- `Program.items` includes the injected prelude (`Ordering`, `Hasher` and the core traits) with
  synthetic spans (`Span::is_prelude()`). Anything that walks the items must skip them.
- `SemaContext.expr_types` can hold unresolved type variables, for example for an `if`
  expression, and the unifier's substitution table is not exposed. A backend therefore
  cannot rely on `expr_types` alone for concrete types. The emitter derives types from its
  own lowering and uses `int_literal_types` to catch sized integer literals. A real backend
  probably needs sema to publish resolved types; this is a point to plan around.

Found while building the enum slice and probing for the roadmap, same status (found, not fixed):

- **Closures are an unchecked channel across tiers.** A `@tier(low)` function can call a
  function-typed parameter, and sema accepts a closure that allocates GC structs being passed into
  it (probed, including the allocating case). The call-tier check covers named calls only. This
  breaks the Stage 1A premise that LOW code never starts a collection, which is what makes a LOW
  boundary cost 0 to 0.4 ns and raw pointers into the GC heap safe. A function type needs a tier.
- **Which tiers may call which** (probed, every pair): HIGH may call HIGH, MID and LOW; MID may
  call MID and LOW; LOW may call only LOW. Calling a higher tier is a sema error.
- **No arena value can cross any call:** not to a named function (even with a `[lifetime L]`
  reference parameter), not to a closure, not returned out of its block. Only ints, strings and
  GC values cross. The Stage 1A callback pattern (MID hands a pointer into its arena to a HIGH
  closure) cannot be written in the language as it stands.
- A closure that captures an int or a GC value can be passed to a MID function and called there;
  a MID function can return a GC struct it received as a parameter; a LOW function can return a
  struct (sema accepts it).
- Arena enums with scalar payloads are fine; an arena enum that holds another arena enum is
  rejected by sema, like the struct case.
- The interpreter prints an enum value as `Type.Variant` and compares enums by variant.
- The prelude is `Ordering`, `Hasher` and the core traits (there is no `Option`), so an optional
  arena reference cannot be built from a library type either.

Found while building the struct slice, same status (found, not fixed):

- Structs have **reference semantics** in the interpreter: `let b = a`, passing to a
  function, and `let c = o.i` for a nested struct all alias. `examples/arena_demo/ast_builder.ubl`
  calls `Span` a "plain value type, copy freely", which is not what the interpreter does.
- **The first `examples/arena_demo/ast_builder.ubl` was a sketch that did not parse.**
  `arena` is a reserved word (so `arena: Arena` fails), `arena.alloc`, `alloc_str` and
  `alloc_slice` do not exist in the Ubel front end (only in Rust test code), lambda
  return-type annotations are rejected, and the `from a in args select ...` form was removed.
  It has been rewritten to run (2026-10-23, see "The target program" under Next stages).
- **A recursive arena tree cannot be written in today's language.** Enums cannot take a
  lifetime parameter and cannot carry arena references (`enum E [lifetime L]` is a parse
  error). A user-declared `Maybe<&L Node>` held in an edge struct field is rejected by sema as
  escaping the block. `&L Node?` parses, but `null` is rejected for it (`expected &L Node?,
  found null`), and neither `none` nor an `orelse` operator exists, so there is no way to
  build a leaf. The prelude has no `Option`. Fixed-shape node graphs (one edge struct per
  node shape, mandatory `&L` fields) work, and so do recursive GC enums. This is a language
  gap, not an emitter one: the bootstrap goal needs optional arena references, arena-capable
  enums, or arena-resident lists.
- Passing an arena value as a call argument is rejected by sema even when the parameter is a
  lifetime-generic reference (`fn eval_call [lifetime L] (c: &L CallNode)` called with
  `&call` inside `with arena`). In practice arena nodes have to be built and read inside
  one function; only ints and strings cross a call. Lambdas take their body right after the
  parameter list (`fn(v: int) $"{v}"`) with no return type.
- `mid` (and presumably `low`, `high`) cannot be used as a field name.
- Inside `with arena`, sema leaves some expression types `Unknown` (field access on an arena
  struct and every operator built on it, and assignments). The emitter derives those types
  itself and lets `Unknown` through only for the expression kinds it lowers.
- A plain struct cannot hold an arena struct, even from the same arena: sema reports it as
  escaping the block. `edge struct` with a lifetime and `&a` fields passes sema and the
  interpreter, so that is the intended way for arena values to point at each other; the
  emitter does not support it yet. This is the central pattern of `ast_builder.ubl`.
- A GC struct can be stored into an arena struct field. An arena struct passed as a call
  argument, or stored into a GC struct's field, is rejected by sema (probed with a helper
  that returns its argument and with a store into a parameter). MEMORY_MODEL.md still says
  argument passing is unenforced; either that text is stale or these rejections have another
  cause. Not investigated.
- `Unique.new(P { ... })` passes sema but the interpreter panics on `u.x`
  (`cannot access field 'x' on Unique`), so LOW construction has no interpreter oracle yet.
- Sema treats `int` and `i64`, and `ulong` and `u64`, as different types (`expected i64, found int`), although the
  interpreter gives them one value type and the emitter one representation. An unsuffixed literal too large for `i64`
  is a `u64` and does not go into a `ulong`.
- `let x: T = e` takes its type from `e`; the emitter ignores the annotation (sema has checked it). That is harmless for
  the integers, and it is why `let x: short = 5` needs no refusal.
- Negating an unsigned integer used to pass sema and panic in the interpreter at run time (`cannot negate u8`); the
  operator checks added to the front end since then reject it in sema (`operator `-` is not defined for `u8``).
- `short` and `ushort` are widened by sema and by the interpreter (`70000 as short` is `70000`); `byte` is `i8`, which
  is signed, and `ubyte` is `u8`.
- `Str`, with a capital, is another spelling of `string` for sema and the interpreter; the self-hosted tokenizer writes
  its string fields that way. The emitter accepts it since M2a (example 37).
- `else if` is a parse error here (`unexpected if ... expected '{', 'then'`); an `if` inside an `else` block parses. Float
  literals are not allowed as patterns (also a parse error), so a `match` on a `double` can only have `_` or a name arm, and
  the emitter refuses it anyway (`match` on anything but an enum or a string).
- Sema allows no implicit conversion between `int`, `float` and `double`: `let c: float = 1.5` and `x * 2` for a `double`
  `x` are type errors (a `float` literal needs the `f` suffix).
- The builtins `sqrt floor ceil abs min max` have a `Numeric` result that unifies with any numeric annotation, so
  `let x: int = sqrt(16)` passes sema, and the interpreter then holds a `double` in a variable declared `int` (it prints
  `4`; `x + 1` is `5`). The emitter follows the value's type (an annotation is ignored, see above), so that program prints
  the same natively; `x + 1` or `twice(x)` with an `int` parameter is refused as "the operands of this operator have
  different types". A tighter result type in sema would remove the case.
- A `float` literal is lexed as an f64 and then narrowed to f32 (`FloatLit` in the lexer), which is two roundings; the
  interpreter and the emitter use the same f32, so they agree. Whether that always equals Rust's direct decimal to f32
  parse was not checked.
- Sema's recorded expression types contain unsolved inference variables: `List.new()` is `List<?T8>` for the emitter even
  where the annotation fixes it, so a type recorded for an expression can be less than sema knew. A last pass that resolves
  the variables in `expr_types` (a zonk) would let the emitter read `List<int>` there; 9 of the 187 fixtures are refused only
  because of it, and the emitter now takes the type from the place the list is stored instead (see Lists).
- Sema accepts `outer.push(p)` where `p` lives in an arena and `outer` outlives it, but rejects `outer[0] = p` (TIER-004). The
  interpreter keeps everything alive, so it shows nothing; the emitter refuses the `push`.
- An unsuffixed integer literal passed to `push` on a sized-integer list is an `int` to the emitter (sema does not give it the
  element's width the way it does for a `let` annotation), so `is.push(5)` on a `List<i32>` is refused with "expected i32 but the
  expression is i64"; a suffix (`5i32`) or a typed variable works.
- The interpreter's `==` on lists is identity (`Rc::ptr_eq`), and `pop`, `first` and `last` of an empty list are `null`.
- Plain `int` arithmetic in the interpreter goes through `f64`: see "Known differences from the interpreter".
- (M3b) `for x in xs` in the interpreter iterates a snapshot of the list (`value_to_iter_vec`), so pushes and element writes in
  the body are not seen by the loop; the emitter copies the elements to match (see Lists, M3b).
- (M3b) Sema gives `pop`, `first` and `last` the type `T?`, while the builtin table in `list_methods.rs` says `Elem`; the other list
  methods were not examined. Sema accepts a `T?` where a `T` is wanted (`let v: int = xs.first()`), and the interpreter then keeps
  `null` in the `int` variable (it prints `null`); the emitter refuses that.
- (M3b) `a or 0` is the boolean `or` (sema: "expected bool, found int"); the unwrap forms are `or return`, `or return v`, `or break`
  and `or continue`. `or return` followed by a line break appears to take the NEXT line as its return value: with
  `let p = xs.first() or return` and `println(p.name)` on the next line, the emitter reported `p` as unknown on that line, which is
  what that parse gives. Write `or return` with a value, or put a block boundary after it.
- (M3b) A field read through a null optional is a runtime error in the interpreter ("cannot access field 'x' on null", exit status
  1); the emitter stops with the same status and prints the message to stderr, which the suite does not compare.
- (chat 9) A function whose last statement is an `if` or a `match` is that function's value in the interpreter (`fn abs(x: int) int { if x < 0 { 0 - x } else { x } }`), but the emitter compiled such functions and the program then stopped with "a function with a return type reached its end without returning": a silent miscompile that no example showed, because they all use an explicit `return`. Found by writing binary-trees. Fixed in `lower_body`: a tail `match` gives the value (arms that `return` keep working); a tail `if` is a value when it has an `else` and every branch ends in an expression, in another such `if`, or in a `return`, with at least one value (so `if x > 0 { 1 } else { return 2 }` works); a tail `if` without `else` whose branch gives a value is refused (`u_tail_if_no_else`, `u_tail_elif_no_else`: sema accepts it and the interpreter returns the value on that path only). Example `54_tail_value`. Not covered: a block-bodied closure whose result type is still open keeps the old behaviour.
- (chat 9) Sema learns no element type from `push`. The patch that resolves inference variables fixes `let xs: List<int> = List.new()`, but four fixtures write `let items = List.new()` and then `items.push(1)`; the element variable stays unbound after the push, so they are still refused ("`List.new()` where the element type is not known here"). Two ways out: sema binds the element type from the pushed value (this changes what sema accepts, for example a list that is pushed an int and then a string), or the emitter infers it from the first push (no language change). Decided by the owner on 2026-11-22: sema binds it (see the Log entry of that date).
- (chat 9) The native backend refuses an allocation in a `@tier(mid)` function that is not itself inside a `with arena` ("where it allocates is not decided yet"). Sema and the interpreter accept the arena version of binary-trees (depth 10 prints 2047), so this is a design decision about how a MID callee finds its caller's arena, not a missing feature. It blocks the tier comparison in `langbench` (HIGH against MID against LOW on the same program), which is the number that tests Ubel's central claim. Built as stage 1 of D10 in chat 10 (provisional); see the paragraphs under the struct table in Tier lowering. With it `binarytrees_arena` builds natively. Its first sandbox number was 5.2x of Rust and no faster than Ubel HIGH: 1.9 s of 2.6 s were system time, 820,635 page faults, because every `with arena(512MB)` round maps a fresh chunk and unmaps it at the end. Keeping big chunks for reuse in the runtime (adopted in chat 10, decision D12, see the log) took the run to about 0.5 s with 12,363 faults, level with Rust here. See LANGBENCH.md, Ubel MID in the sandbox.

### Toolchain notes

The root `Cargo.lock` is format v4, which needs cargo 1.78 or newer, and `miette`'s
`fancy` feature pulls in a `backtrace` release that needs Rust 1.81. To build the core
crate on Rust 1.75 the lockfile had to be marked v3 and `backtrace`, `addr2line`, `gimli`
and `object` pinned to older releases. The lockfile shipped with `crates/ubel_llvm` is
already pinned that way and builds on both old and new cargo; the root lockfile is
untouched.

## Could the playground do this?

The question: the web playground runs Ubel in the browser by compiling the interpreter to
WebAssembly. Can the LLVM pipeline be offered the same way? Split into four parts, with what
was tested and what was not.

| part | verdict | evidence |
|---|---|---|
| **Show the generated IR** next to the program | **very likely feasible, small** | The emitter is pure Rust over the same core and parser crates the playground already compiles to wasm, with no libLLVM and no file access in the library. **Not tested**: this sandbox has no wasm32 Rust target. A `cargo check --target wasm32-unknown-unknown` step in CI would settle it. |
| **Run** the emitted code in a WebAssembly engine | **works** | Tested: the IR for all 10 runnable examples compiles with `clang --target=wasm32`, links with `wasm-ld` against a freestanding runtime (`wasm/wasm_rt.c`, printing and traps imported from JavaScript) and runs in Node with output identical to the interpreter and no arena left alive. The binaries are 0.5 to 1.4 KB. See `scripts/run_wasm_demo.sh`. |
| **Compile** IR to wasm inside the browser | **possible but heavy** | Browser builds of LLVM exist and accept LLVM IR and a WebAssembly target. One packaged browser compiler is about 60 MB and reserves 256 MiB of wasm memory; Wasmer's clang-in-browser demo is a 100 MB download. Not tried here. Only sensible as an opt-in feature, not the default playground load. |
| **HIGH tier** (the GC) on wasm | **needs design work** | The PoC collector finds roots by scanning the machine stack and registers conservatively. In WebAssembly the operand stack and locals are not addressable memory, so that cannot see them; only the linear-memory shadow stack is visible. HIGH on wasm needs precise roots, for example an explicit shadow stack that the compiler maintains. This is reasoning from how wasm works, not something tested here. `mmap` and the register spill (`__builtin_unwind_init`) also do not exist there, so the runtime needs a port. MID and LOW are not affected the same way. |

What the demo did **not** cover: the Stage 1B subset never allocates from the GC heap and
never allocates from an arena (it only creates and destroys them), so the demo says nothing
about GC or arena allocation in wasm. Timings in a browser would not represent native
performance either, so this is a demonstration vehicle, not a benchmark.

A reasonable order, if the playground is pursued: first an "IR" panel (emit in the browser,
no compiler needed), which also shows the tier-boundary comments and the arena create and
destroy calls; then, optionally, an opt-in "run as compiled code" that loads an in-browser
LLVM only on demand; and only if browser-only execution of HIGH matters, work out precise
roots first. A second option is a small direct WebAssembly backend for the same subset, which
avoids the 60 MB compiler, at the cost of maintaining a second backend that does not exercise
LLVM. That trade-off is for later discussion.

## Validation still to do

None of this has been started, and the plan is open to change.

- **Compare against mature implementations.** The Stage 0 workloads should be written
  idiomatically in C, Rust, Go and C# (and perhaps Java), so Ubel's numbers sit next to
  real runtimes and not only next to each other. This needs a fair method: matching
  object sizes and allocation behaviour, warm-up, pinned CPUs where possible, and the
  same checksums.
- **Build a small real application in Ubel** during the PoC, as an end-to-end test of the
  compiler and the memory model. The candidate shape is an expression parser and evaluator
  like `ast_builder.ubl`, or a Mid Engine style workload (per-frame temporary data, ECS
  queries, packet processing). To be chosen together.
- **Benchmark methodology.** The report now prints the host CPU model (added after three
  runs showed the x86 pool varies). Still to add: warm-up runs, dispersion (for example
  median absolute deviation), the raw timing samples, explicit inputs and allocation counts,
  and hardware counters where available. The minimum of N runs is easy to
  flatter on shared runners.
- **Memory safety beyond checksums.** Equal checksums do not prove memory safety. The
  forced-GC self-test and the ASan/UBSan runs help; sanitizers cannot see through the
  conservative collector, so collector correctness needs its own stress tests.
- **GC research.** Notes on Go, Java, .NET and Swift collectors, with the claims that
  were checked and the ones that were wrong, are in `docs/GC_RESEARCH.md`.

## Limits of the runtime

- One pointer mask describes up to 64 pointer-words: 512 bytes on 64-bit, 256 on 32-bit. A
  bigger object that holds pointers is an array allocated with `ubel_gc_alloc_array` (a mask per
  element, any total size); a pointer-free object can be any size. Size classes go up to 32 KiB
  and larger objects take runs of whole spans. See `docs/GC_LARGE_OBJECTS.md`.
- HIGH zeroes memory; MID and LOW do not, as an allocator for each tier would.
- 32- and 64-bit targets are supported: sizes and pointer masks are derived from the
  target's data layout, and `run_bench.sh` sets the width of `size_t`.
- A scannable arena is scanned conservatively and in full at every collection (the whole
  of each retired chunk, the bumped part of the current one), so its cost grows with arena
  size.
- A plain arena that holds the only reference to a GC object is a bug, not a supported
  mode. `xit_arena_plain` exists only to demonstrate it.
- A global or static variable is a GC root only if the memory holding it is registered with
  `ubel_gc_add_root` (and unregistered with `ubel_gc_remove_root` before that memory goes away). The emitter
  registers nothing: the only globals it defines are `private unnamed_addr constant`s (string literals and
  static closure objects), which hold no heap pointers. A language feature with mutable globals would need
  the emitter to register them. Nothing here is thread-safe.
- The stack scan is conservative, so a word that merely looks like an address keeps an object alive. On
  64-bit that is rare; on 32-bit a random word lands inside the heap often enough to see (probability
  about heap-in-use / 4 GiB per word). The runtime keeps its own frames free of such words (no
  `setjmp` buffer, clock readings in statics, a wiped zone below `ubel_gc_collect`), but the program's
  own stale slots are out of its hands. `rt_gc_test` scrubs the stack below each test frame for that reason.
- Emitted struct objects are limited to 32 fields so they fit a GC object on 32-bit targets.
- ASan's fake stack (`detect_stack_use_after_return`) can move locals off the real stack,
  where a conservative scan cannot see them. The struct programs pass with it on and off at
  -O0 and -O1, but nothing guarantees that, so treat sanitizer runs of GC programs with care.

## Bugs found while building this

- The first version assumed 8-byte words, so on a 32-bit target (Termux on `armv7a`) the
  collector read the wrong slot, never followed list `next` pointers and freed live
  nodes. Fixed by working in pointer-sized words and deriving layout from the target.
  `--selftest` exists so this class of problem shows up as a failure instead of a
  plausible-looking table.
- The tree workload's depth and repetition arguments were swapped in the harness wrapper.
  Checksums still matched, because all three tiers got the same wrong inputs, which is why
  the allocation counts are also worth checking.
- Emitter: a parameter's register was named `%p.<index>` and a local's stack slot
  `%<name>.<n>`, so a local called `p` could collide with parameter 1. No earlier example
  used a variable `p`, so it stayed hidden until the struct examples. Parameter registers are
  now `%.arg<index>`, a name no identifier can produce.
- Runtime: the conservative stack scan reads poisoned stack words, so a sanitizer build of
  any program that collects reported a stack-buffer-overflow inside the collector. The two
  functions that read the stack are now exempt from ASan instrumentation.
- Runtime, 32-bit only (found 2026-11-04 as an `rt_gc_test` flake, about 0.9% of runs in `large_basic`,
  `array_ptr` and `array_large_children`, always on a 32-bit build, never on 64-bit, so CI did not see it).
  The collector kept dead objects alive through words in its own frames that only look like addresses:
  (1) the `setjmp` buffer in `scan_roots`: glibc stores `esp` and `eip` XORed with a random per-process
  guard and leaves 128 bytes of signal mask uninitialised, so the same random words were read on every
  collection of a run; (2) `t0/t1/t2` in `ubel_gc_collect`: the low word of a nanosecond clock falls inside
  a 5 MB object for about 5 ms out of every 4.3 s, wider than the test's retry window. Fixed: `scan_roots`
  relies on `__builtin_unwind_init` alone, readings go through a `noinline` `stamp()` into statics, and
  `clear_scan_zone()` zeroes the stack below the collector before the scan. Tests: `register_root` (objects
  held only by callee-saved registers) and `clock_alias` (a clock reading equal to a dead object's
  address; deterministic, and it fails on 64-bit too). Mutants caught: losing the register scan, inline
  clock reads, no `clear_scan_zone`. Removing only `__builtin_unwind_init` is NOT caught, because
  `ubel_gc_collect`'s own prologue already pushes the registers; the two layers are redundant by accident.
- A delivery bug: a nested `README.md` in a replacements archive was captured by the
  standing manifest's filename-based override for `README.md` and overwrote the repo's
  root README. The same hazard applies to any nested `Cargo.toml`; the manifest needs an
  explicit entry for `crates/ubel_llvm/Cargo.toml`.

## Next stages

### The target program: `examples/arena_demo/ast_builder.ubl`

Rewritten to run (it parses, passes sema, and the interpreter prints the reference output;
the arithmetic in it was checked by hand). It builds `square(a + b)` two ways and checks
that they agree: a recursive GC enum tree (`Expr`, with `show` and `eval`, in HIGH) and a
fixed-shape arena graph of edge structs (in MID, evaluated through `&L` references, with
the result handed to HIGH as a string by a callback). It also runs a thousand short-lived
arenas. It is the program the native emitter was grown toward, and since A7 **it compiles**: its
native output is identical to `ast_builder.expected` at -O0, -O2 and under ASan+UBSan, at 64 and 32
bits, and it runs in the equivalence loop like every example (A8).

What it needs, by part, in the order I would build it (reasoned, not yet measured):

1. ~~Edge structs with `&L` fields, borrows, lifetime parameters on functions.~~ Done
   (slice 3, see above): a struct value is already a pointer, so `&x` is the same pointer
   and a `&L T` field is a `ptr` field. `checksum` and `build_and_eval` minus the callback
   compile and match the interpreter.
2. ~~Enums with payloads and `match`.~~ Done (slice 4, see above), with the provisional
   uniform-object layout.
3. ~~**Strings as values** (interpolation that builds one, `==`, printing one).~~ Done (A6, see
   "Strings" above), after deciding D3b and after large-object support in the collector
   (`docs/GC_LARGE_OBJECTS.md`: a string can exceed 512 bytes, and the GC path uses the same
   allocator). Then string `+` and ordering (A6b). Strings built in arenas (the D3b sema patch) and a
   string field in an arena object (scannable arenas) are done. String methods: the ones that read a
   string are done (A9, see "String methods" above), and so is `match` on a string (A9b, see "String
   match"), and the methods that build a string are done (A9c); `chars` and `split` stay refused because they
   return lists.
4. ~~**Non-capturing closures** passed to a MID function and called there (`cb(result)`).~~ Done
   (A7, see "Closures" above). This completed `build_and_eval` and `compile_expression`, and with
   it the target program (A8). Capturing closures followed (A7b). Open: captures of strings, structs,
   enums and closures, `mut` captures and captures from more than one level out.

Parallel track that does not block the above: run the slice 3 CI workflows, and the GC
hardening items in `docs/GC_RESEARCH.md` (large objects, global roots and the collect-on-every-allocation
debug mode are done; what is left is stress over more pointer locations as the emitter grows), since items 2 to 4 all allocate more kinds of object.

Decisions the language still owes the emitter: where a MID helper outside `with arena`
allocates (the target program sidesteps it, because sema stops arena values crossing calls
anyway), how LOW allocates, and the recursive-arena-tree gap above. Other open candidates:
publish resolved types from sema, the cross-language baselines, and the benchmark
methodology work.

**The full plan, including the design phase (collector, arenas and allocation types, LOW, the
cross-tier communication matrix and the proof), is in `docs/LLVM_ROADMAP.md`.**

### CI job summaries

Both workflows build their job summary with scripts in `crates/ubel_llvm/scripts/`, so the report
can grow without editing a workflow file (the workflow yml cannot be delivered through the
replacements flow and is committed by hand, once). `ci_info.sh` prints a run-info table: commit,
workflow run, who started it, machine, CPU, OS and runner image, compiler, Rust, and the
workflow inputs. For the Stage 1B workflow, `run_equiv.sh` now also writes `results.tsv` (every
check) and `metrics.tsv` (per compiled program: IR size, functions, allocation sites, one timed
interpreter run and one timed -O2 run, and the collector's statistics, which the runtime prints
to stderr at exit when `UBEL_STATS` is set), and `ci_report_emit.sh` turns them into the summary:
verdict and counts per kind of check, a feature table whose status follows the results of the
examples that prove each row, a table of compiled programs, collector activity, every refusal
with its reason, the target program's status and first blocker, any failures, and the raw log.
The benchmark summary now starts with the same run-info table and ends with the GC self-test
log. The timings in the Stage 1B report are single wall-clock runs on a shared runner and are for
orientation, not measurement.

## Log

- 2027-01-02 (chat 20): **`return`, `or return` and `break` take a value only from their own line (owner).** A bare `or return` in a `void` function no longer swallows the next statement. The value after `or return` is now name-, type- and tier-checked; all three passes skipped it.
- 2027-01-01 (chat 20): **S4c1 built: optional `Unique` fields in `check` and `run` (provisional).** `&n.next` is an optional reference unwrapped by `or` or `match`, `take()` leaves `null`, and a field read through an optional `Unique` is typed, which closes a missed double move. `ubel build` still refuses these (S4c2). `sema/type_infer/unique_refs.rs`, `interpreter/eval/unique_ops.rs`, `docs/LOW_DESIGN.md`.
- 2026-12-31 (chat 19): **S4b built: a LOW struct that holds a `Unique`, natively (provisional).** Per-part drop flags, partial moves, borrows. Found on the way: reading freed memory through a kept or same-call reference (now refused), and that the sanitizer runs never instrumented generated code. Details: docs/LOW_DESIGN.md.
- 2026-12-28 (chat 19): **S4a built: moves by place (provisional).** Partial moves as in Rust, in `sema/move_paths.rs`. Closes holes where a second move passed `ubel check`, and accepts `p = wrap(p)`. Open: the native build and the interpreter order `xs[i()] = v()` differently. Details: docs/LOW_DESIGN.md.
- 2026-12-25 (chat 18): **S3b2 built: `Unique<T>` natively (provisional).** `Unique.new`, one `malloc`'d block per owner, a one-byte drop flag, and the block freed at every exit of its scope; `*p`, `get`, `take`, `set`, field access and `deref p = v`. A `T` is a number, `bool` or a struct of those. Owner decisions from the S3b forks (a drop flag per owner; `take` consumes `p`; refuse the moves sema cannot see; any pure-data struct) are in LOW_DESIGN, which also lists what is refused. Found by testing and fixed: (1) `for` loop bodies, `if`/`match` value branches and `unsafe` blocks pushed their own scope without dropping it, so a `Unique` declared there leaked every iteration (my first tests only used `while`): every scope is now opened and closed by `push_scope`/`pop_scope`; (2) a `return` inside a closure would have emitted the drops of the function around it into the closure's function: a closure body saves and restores the owners; (3) `s.x = take_it(s)` wrote into the freed block (the place to write is taken before the right side runs, and sema does not see the move): every use of a `Unique` tests its flag and stops with a message. An edit of mine that removed the flag's initial `store` as dead code segfaulted at `-O2` before scopes were fixed; the store is back, as a guard. Verified on master ed7a976 (the async chat's AS7 work and the `@cfg` syntax change were pulled during the work) plus the changes: cargo test 84 binaries, 2617 passed, 0 failed, 1 ignored; doc examples 233/0/4; run_ubel_build 79 supported, 7 FFI, 71 refusals, 265 err_ rejected, 36 ok_ built, 197 ok_ refused; run_equiv 164/0 at 64 bits and with `-m32` (65_low_unique identical to the interpreter at -O0, -O2 and ASan+UBSan). Mutation: 43 mutants of the new emitter code, 41 killed; the two survivors are defensive (the flag's initial `store`, and a `&Unique` branch in `ty_of_sema` that nothing reaches today). Four others survived at first and were killed once a test was added or tightened: a bare `return` in a `void` function, a double move hidden in an assignment target, a `:=` as the body of a `match` arm, and the size of a struct's block. Not verified: AArch64, macOS, Windows, wasm32, clang newer than 20, GC stress mode for the whole suite, the engine demo (not re-run since S2); the formatter, LSP and editor grammars do not know the new rules (no syntax changed). The sandbox restarted several times; touched files were compared with verified copies each time. Next: S4, drop glue for a struct that holds a `Unique`.
- 2026-12-20 (chat 18): **S3b1 built: `*p`, `deref p = v`, `p.get()`, `p.take()` and `p.set(v)` on a `Unique` (provisional).** The owner decided the S3b forks, one tappable question each: a `Unique` that is moved on only some paths is freed with a one-byte drop flag per owner (recommended); `p.take()` consumes `p` (Rust's move out of a box); the emitter refuses the `Unique` moves that sema cannot see (recommended); `Unique.new` may hold a scalar, a `@copy` struct or any pure-data struct. The owner also said that design questions are to be asked in the current chat and not left to a handover, and that a handover comes only when asked for. S3b is split in two to keep deliveries small: S3b1 is the shared core and the interpreter (nothing in the emitter changed, so the native build still refuses a `Unique`), S3b2 the emitter. Checked first on master fe49c97: `*p` on a `Unique` was TYPE-114, and a statement that starts with `*p = 7` is parsed as a product that continues the line above, so it is written `deref p = 7`. Built (core only): sema types `*p` as the owned `T` and types the three methods (`unique_builtin_method`; a method of the owned struct with the same name wins and a `Unique<List<T>>` keeps the list's own `get` and `set`); `move_facts` treats `*p`, `p.get()` and `p.set(v)` as reads of the owner and `p.take()` as a move (a first version let `p.set(..)` after `p.take()` through: `get` and `set` are builtin instance method names, and that rule leaves a receiver unvisited, so a tracked `Unique` has its own branch before it); the interpreter gives the value out and replaces it in the variable that holds the `Unique`. Tests: `crates/rd_parser/tests/unique_access.rs` (33) and two doc examples under MOVE-001. Verified on master 7e4d5de (pulled during the work: the async chat's AS7 checkpoint 1) plus the changes: cargo test 82 binaries, 2576 passed, 0 failed, 1 ignored; doc examples 223 passed, 1 failed, 4 skipped (the failure is web/site/src/errors/parse.md:126, which still expects PARSE-004 for an `async fn` in a trait that AS7 now accepts; not touched here); run_ubel_build 78 supported, 7 FFI, 71 refusals, 263 err_ rejected, 36 ok_ built, 195 ok_ refused; run_equiv 163/0 at 64 bits (no -m32: no example reaches the new paths natively). The mutation run was made on the fe49c97 base; the files it mutated differ from 7e4d5de only in unrelated async hunks of `type_infer.rs`. Mutation: 23 mutants of the new code, 23 killed, no survivor in the end. Two survived at first and were fixed: removing a second `apply` of the owned type (`apply` resolves only a top-level variable chain, so a `Unique` built through a generic function needed a test, which is there now), and removing the `Unique`-only condition on the `get`/`set` rule (a struct's own `get` called after the struct was moved went unflagged: the condition is dropped and a test pins it); both re-ran killed. Not verified: `-m32` for S3b1, AArch64, macOS, Windows, wasm32, clang newer than 20; the formatter, the LSP and the editor grammars (the syntax did not change). The sandbox restarted four times during the work; the touched files were compared with the verified copies after each restart. Next: S3b2, the emitter (Unique.new, malloc, a drop flag per owner, automatic drop on every exit path).
- 2026-12-20 (chat 17): **S3a built: a `Unique` is found by its inferred type, and a field read or an index is not a move (provisional).** The owner chose, for S3, to close the move checker's `Unique` gaps first and to build `Unique.new`, malloc and drop after (S3b), over building the emitter first and refusing the shapes sema cannot see, and over emitter first with the gaps closed right after. Real `ubel check` runs on master 92e2089 before the change: a `let`-bound `Unique` moved twice, or moved on one branch and read afterwards, was MOVE-001; a `Unique<P>` parameter moved twice and a `Unique<P>` that came back from a call moved twice were both accepted; and reading two fields of a `Unique` local (`let a = p.x`, then `let b = p.y`) was wrongly MOVE-001, because a field read counted as a move. Built, core only (sema; nothing in the emitter or the interpreter): `sema/move_struct.rs` now returns `MoveOnly { structs, uniques }`, the second set being the locals and by-value parameters whose inferred type is `Unique<T>`, with the same rule that a name is tracked as one kind only if every binding of it is that kind; `move_facts::collect_with_tracked` replaces `collect_with_extra` and tracks both; for every tracked name a field read and an index (`xs[i]`) are reads, not moves, and a comparison, an interpolated string and the arguments of `println` borrow; a method call on a `Unique` whose name is neither a builtin instance method nor user-declared still consumes it, as before, while the same call on a struct stays a read (S2b, now pinned by a unit test); `&Unique<T>`, `&mut Unique<T>` and `Shared<T>` parameters are not tracked; the diagnostic is MOVE-001 with the `Unique` hint. Found by the full cargo test on the way: the first version made a method call of unknown name on a `Unique` a read, which broke the core unit test `user_declared_method_call_is_not_a_move_when_its_name_is_supplied`; the narrow rd runs had not included the core unit tests, now they do. New: docs/LOW_DESIGN.md S3a subsection, a tested example under MOVE-001 on errors/ownership.md, 25 tests in crates/rd_parser/tests/move_unique.rs, two core unit tests in move_facts.rs, three fixtures (err_unique_param_moved_twice, err_unique_call_result_moved_twice, ok_unique_field_reads). Figures (master 92e2089, the tree tested; tarball and patch applied with the real applier on a pristine worktree, same files): cargo test 80 binaries, 2519 passed, 0 failed, 1 ignored; doc examples 222/0/4; run_ubel_build 78 supported, 7 FFI, 71 refusals, 263 err_ rejected, 36 ok_ built, 193 ok_ refused, all checks passed; run_equiv 163/0 at 64 bits (not run with -m32: no emitter or interpreter change); mutation: 17 mutants of the first version and 13 of the final move_facts code, all killed (one, a struct's unknown-method call counted as a move, survived until a unit test pinned that a struct only reads it). Known gaps, all under-approximations (a safe program is never rejected), so S3b must not rely on sema for them: a `Unique` that a pattern, a loop variable or a closure parameter binds; closure bodies; a move out of a field and a `Unique` held in a struct field (S4); a move inside an `if`, `match` or block used as an expression; `&p` of a moved value.
- 2026-12-16 (chat 16): **S2c and S2d built: `@copy` structs are copied, in the interpreter and in the native build (provisional).** Decided by the owner for S2: a `@copy` struct is copied at the boundary when HIGH or MID passes it by value into a LOW function and any other struct is aliased, and what a `@copy` struct may hold is Rust's rule for Copy. Where a `@copy` struct is copied, the same in both: when it is passed into a LOW function (from any tier), when a LOW function gives one back, when one is bound with `let` (a statement `b := a` is a `let`) inside a LOW function, and when one is assigned to a local variable inside a LOW function; HIGH and MID code keeps sharing, a struct that is not `@copy` is never copied (aliased, the caller's later use unchecked), a nested `@copy` struct is copied with its parent. Interpreter (S2c, core, shared): `Interpreter::copy_structs` (the `@copy` names) and `in_low` (true while a LOW body runs), a new `eval/copy_value.rs` with `copy_if_copy_struct` (copies the field map, recurses into nested `@copy` structs, clones everything else; not `deep_clone`, which would also copy what a reference points at), applied in `run_function` (the arguments in and the result out, for a LOW callee), at `let` and at plain assignment while `in_low`. Native (S2d, emitter only): `StructInfo::is_copy`, `copy_struct_value` copies into a fresh entry-block frame slot with `llvm.memmove` for an argument to a LOW function and for `let` in LOW unless the value is a struct literal or a call result (which has a slot of its own); assigning a `@copy` struct to a local variable in LOW is now allowed and copies the bytes into the variable's slot (the first S1 refusal, lifted for exactly that case because every `@copy` local owns its slot); a field, a list element and a struct that is not `@copy` are still refused. The S1 difference for a returned struct is gone for a `@copy` struct and remains for any other (native copies, the interpreter returns the same object). `run_method` is not changed and the expression-bodied branch of `run_function` carries the same edit but no test reaches it. New: example `64_low_copy` (interpreter equal to native at both widths, and under GC stress 1 and 3 natively), `63_low_struct` comments updated (`bump` now changes its own copy), 12 tests in crates/rd_parser/tests/copy_semantics.rs, 11 new emitter tests in crates/ubel_llvm/tests/low_struct.rs (32 in all), an S2c and S2d subsection and an answered open question in docs/LOW_DESIGN.md. Found by mutation testing and fixed: returning a parameter that was already copied on the way in hid a missing copy on the way out, so a test now returns a `@copy` field read out of a non-`@copy` struct. Figures (the tree tested on master 4889e85, which master has since moved past with the async chat's commits, none of them touching these files; tarball and patch applied with the real applier on a pristine worktree of the newer master, same files): cargo test 79 binaries, 2471 passed, 0 failed, 1 ignored (run before three tests were added and one unreachable `:=` expression edit was removed; all ubel_llvm tests re-run in release on the final emitter: 13 binaries, 186 passed, 0 failed); run_equiv 163/0 at 64 bits and 163/0 with -m32; doc examples 219/0/4; run_ubel_build 78 supported, 7 FFI, 71 refusals, 261 err_ rejected, 36 ok_ built, 192 ok_ refused, all checks passed; 17 mutants of the new code (9 in the interpreter, 8 in the emitter), 16 killed (1 to 5 failing tests each, one only after the copy-out test was added) and one, a copy on the expression form of `:=`, which no statement reaches, was removed instead. Not verified: AArch64, macOS, Windows, wasm32, `run_method`, a `@copy` struct in a LOW closure body, the whole suite in GC stress mode, the formatter, LSP and editor grammars (no syntax changed).
- 2026-12-16 (chat 16): **S2b built: struct values move in LOW (provisional).** The owner chose, for S2, that the move checker recognises a struct value type-driven (sema's inferred types) and not syntactically as it does for `Unique` (not the recommended option). Built, core plus a one-line emitter change: `sema/move_struct.rs` finds, for every free LOW function, the locals and by-value parameters whose inferred type is a struct that is not `@copy` (extern types are plain handle values and never move), by name and only when every binding of that name in the function is such a struct; `move_check::check_program_typed(program, &ctx)` is the new entry (`check_program` is unchanged) and `move_facts::collect_with_extra` tracks the names; a bare use moves (`let b = a`, `f(a)`, `return a`, a struct literal field), a field read (`a.x`) is not a move but is a use after a move, and comparisons, interpolated strings and the arguments of `println` and `print` only borrow, as in Rust; the code is MOVE-001 with its own hint (`MoveError::StructUseAfterMove`, `Violation::is_struct`); the emitter now accepts `@copy` on a struct (it refused every attribute on a struct) and the attribute means nothing there yet, copying comes with S2c and S2d. Found by the sweeps and fixed on the way: extern handle types were tracked as structs (three extern_handles tests), `a == b` and `println(a)` counted as moves, and one prelude_traits program moved a struct twice (`digest(a)` twice), now `let da = digest(a)` once with the same output; `63_low_struct` marks `V` `@copy` because its `driver` uses a struct more than once. New: docs/LOW_DESIGN.md S2b subsection, a struct section and a tested example under MOVE-001 on errors/ownership.md, a registry sentence, a LLVM_BACKEND_STATUS row, 19 tests in crates/rd_parser/tests/move_struct.rs, two emitter tests in low_struct.rs. Figures (master 11c5e00, the tree tested; tarball and patch applied with the real applier on a pristine worktree, same files): cargo test 78 binaries, 2452 passed, 0 failed, 1 ignored (run before one move_struct test was strengthened to use separate statements, which passes in release); doc examples 212/0/4; run_ubel_build 77 supported, 7 FFI, 71 refusals, 261 err_ rejected, 36 ok_ built, 192 ok_ refused, all checks passed; run_equiv 162/0 at 64 bits (not run with -m32: no interpreter change and no emitter change beyond accepting `@copy`); 19 mutants of the new code (17 in core, 2 in the emitter), all killed (1 to 7 failing tests each), three of them only after that test was strengthened. Known gaps, all under-approximations that never reject a safe program: a name that a pattern, a loop variable or a closure parameter also binds is not seen; a closure body is not descended; a move out of a field is not tracked; `&a` of a moved value is not flagged. Not verified: the formatter, LSP and editor grammars (no syntax changed), the whole suite in GC stress mode.
- 2026-12-16 (chat 16): **S2a built: `@copy` is checked (provisional).** The owner chose S2 after S1 landed and decided, one question at a time: (1) when HIGH or MID passes a struct by value into a LOW function, a `@copy` struct is copied at the boundary and any other struct is aliased (moved; the caller's later use is unchecked); (2) what a `@copy` struct may contain is Rust's rule for Copy ("again, what rust does"); (3) the move checker (S2b) recognises a struct value type-driven, by passing sema's types into `move_check`, not syntactically as it does for `Unique` (not the recommended option). Real facts first: `@copy` already parsed as an ignored attribute; `StructDecl` carries `attributes`; `move_check` and `move_facts` are AST-only and track a `let` local only by a `Unique<T>` annotation or a direct `Unique.new` initializer; `SemaContext` records `expr_types` and `binding_types` by span, which S2b will use. Built (core, no change for a program without `@copy`): a new pass `sema/copy_check.rs`, run as pass 6b of `analyse`, reports MOVE-002 `CopyFieldNotCopy` once for each field of a `@copy` struct whose type is not Copy; allowed: numbers, `bool`, `char`, shared references, `Ptr<T>`, other `@copy` structs, and tuples, arrays and optionals of those; refused: `string` (as Rust's `String`), lists and the other collections, `Unique`/`Shared`/`SyncShared`, enums, closures, `&mut`, slices, tasks, a struct that is not `@copy`, and a name it cannot see to be Copy. Small decisions for the owner to overrule: a string is refused though sharing one would be harmless; `Handle<T>` is not allowed; only top-level structs are looked at; `@copy` on anything but a struct is ignored. New: `MoveError::CopyFieldNotCopy` (MOVE-002), a section and a tested example on errors/ownership.md and a row on errors/index.md, registry entries in DIAGNOSTICS_RULES.md, an S2a subsection in docs/LOW_DESIGN.md, 16 tests in crates/rd_parser/tests/copy_attr.rs, fixtures `err_copy_string_field`, `err_copy_list_field` and `ok_copy_struct`. Figures (master 79db5d8, the tree tested; tarball and patch applied with the real applier on a pristine worktree, same files): cargo test 75 binaries, 2378 passed, 0 failed, 1 ignored (run before one assertion was added to a copy_attr test, which passes in release); doc examples 211/0/4; run_ubel_build 259 err_ rejected, 36 ok_ built, 190 ok_ refused, all checks passed; 18 mutants of the new pass, all killed (1 to 9 failing tests each). run_equiv was not run: no example uses `@copy` as an attribute and neither the interpreter nor the emitter changed. Not verified: the formatter, LSP and editor grammars (no syntax changed).
- 2026-12-15 (chat 16): **LOW design D32 decided and slice S1 built (provisional).** The owner chose the LOW design (B3) as the first core backend item and decided, one question at a time: (1) a struct in LOW is a stack value (the Rust model: plain structs on the stack, only `Unique<T>` on the heap); (2) a struct moves by default and copies only when declared `@copy` (rejected on a struct that holds a `Unique`); (3) a `Unique<T>` is freed automatically at scope end; (4) a `Unique<T>` block is scanned by the GC only when `T` holds a GC reference (hybrid; not the recommended option); (5) `*p` / `deref p` and `p.get()`, `p.take()`, `p.set(v)` both work; build order: S1 with the docs first. Real checks first: a field read and write through a `Unique` and through a `&mut Unique<P>` run in the interpreter (the note that it panics was stale), `*q` on a `Unique<int>` is rejected (TYPE-114), a use after a move of a `let`-bound `Unique` is MOVE-001, `@copy` parses and is ignored, `let b = a` on a LOW struct is accepted and aliases in the interpreter. Built, emitter only: a struct literal in a LOW function is an entry-block `alloca` of the struct type (align 16), nothing is allocated; a LOW function that gives a struct back takes a hidden first parameter `%sret` from its caller and copies into it (`llvm.memmove`), and the caller provides the object by its own tier (a GC object with the pointer mask when HIGH calls, the arena when MID calls, a frame slot when LOW calls); three refusals close the ways a pointer into a slot could outlive it or meet the next iteration of a loop: assigning a struct value in LOW, a struct-typed field in a LOW literal, a LOW closure that gives a struct back; `Unique.new` is still refused. Known difference until S2, pinned by a test: a struct a LOW function gives back is a copy natively and the same object in the interpreter. New: docs/LOW_DESIGN.md (the design, the plan S1 to S6, the open questions), example 63_low_struct, `u_struct_low` now refuses an assignment, two new `u_` examples, crates/ubel_llvm/tests/low_struct.rs (21 tests). Figures (master 81afd3c, the tree tested; tarball and patch applied with the real applier on a pristine worktree, same files): cargo test 73 binaries, 2337 passed, 0 failed, 1 ignored (run before the last two tests were added, which pass in release); doc examples 209/0/4; run_ubel_build 77 supported, 7 FFI, 71 refusals, 257 err_ rejected, 36 ok_ built, 187 ok_ refused; run_equiv 162/0 at 64 bits and 162/0 with -m32; the new example equal under GC stress 1, 2, 3 and 7; the engine demo passes against mid-engine c92cfdc; 14 mutants of the new code, all killed (1 to 15 failing tests each). Not verified: AArch64, macOS, Windows, wasm32, the whole suite in GC stress mode, the formatter, LSP and editor grammars (no syntax changed).
- 2026-12-14 (chat 15, second delivery): **FFI is LOW only, steps 2 and 3 built: the rule is TIER-019 and TIER-020 (D31; provisional).** The owner asked for step 3 and then the handover, to return to the core backend. Built: `tier_check.rs` refuses an `extern fn` named outside a `@tier(low)` function (TIER-019, `safe` ones too, any mention) and a `Ptr<T>` outside one (TIER-020: an expression of that type, once per function, or `Ptr<T>` or `Ptr<T>?` in the signature of a non-LOW free function), with an `is_extern` flag on `DefKind::Function`; a tier block gives its functions the tier, so the owner's grouping of the engine demo's wrappers (f19dda4) is accepted. The 28 front-end tests the rule broke (extern_unsafe, extern_decls, ptr_type, cstring_literal) pass with and without it; eight fixtures in `tests/fixtures` got `@tier(low)` (four `ok_extern_*` failed the build sweep without it, four `err_extern_*` said TIER-018 once and would now also say TIER-019); the TIER-018 page of the site error docs had an example that now also drew TIER-019, so its `main` is LOW (the error moves to line 5), and TIER-019 and TIER-020 have pages, index rows and DIAGNOSTICS_RULES rows; `crates/rd_parser/tests/low_only.rs` has 19 tests of what is refused and what stays allowed. Verified on master `f19dda4` plus the patch (58 ops patched with the real applier) and the tarball (1 file created), the tree identical to the one tested: cargo test 71 binaries, 2274 passed, 0 failed, 1 ignored; doc examples 204/0/4; `run_ubel_build` 76 supported, 7 FFI, 69 refusals, 255 `err_` rejected, 36 `ok_` built, 185 `ok_` refused; `run_equiv` 159/0 at 64 bits and 159/0 with `-m32`; six mutants of the rule caught (the LOW test inverted, safe externs exempt, a pointer reported at every use, `Ptr<T>?` not seen in a signature, pointers never refused, the mention check never run: 23, 1, 3, 1, 5 and 7 failing tests); the engine demo, in the owner's tier-block form, passes against mid-engine `399d46d` and `cb92641` (Rust 1.85.1 scratch copies). Not verified: AArch64; the workflow `ubel-engine-demo.yml` for the changed demo; the LSP and the editor against TIER-019 and TIER-020; that C never calls back into Ubel (callbacks are slice 5) and that no other thread allocates during a LOW function, which is the rule's assumption. Next: the owner returns to the core LLVM backend; the LOW design (B3) comes first, because LOW cannot make strings, lists or structs and 2b-2 waits for it.
- 2026-12-11 (chat 15): **FFI is LOW only: D31 decided, step 1 built (provisional).** Asked where the `s.to_cstr()` copy lives, the owner answered that everything FFI should be LOW and that the work must switch to the core backend, because LOW cannot handle strings; then chose: extern calls and `Ptr<T>` only inside `@tier(low)` functions, handles plain values in any tier, enforced in sema as a TIER error. Measured first (docs/FFI_LOW_ONLY.md): the collector keeps an object alive for a `Ptr` held in a local or pointing inside the object, but a `Ptr` has no bit in the pointer mask, so one in a struct field is not protected; a prototype of the rule failed 91 of 2205 tests in 12 files. Delivered: 22 files under `crates/ubel_llvm` (eight native test files, `ffi_01` to `ffi_07`, six `u_` refusals, the engine demo) call C through small `@tier(low)` functions and pass with and without the rule; two `ptr_native` tests are gone (they need a `Ptr` in HIGH or a list made in LOW). Verified on pristine master `2845666` plus the tarball with the real applier (22 replaced, 0 errors, all 22 files cmp-equal; the doc file added after that touches no compiler input): cargo test 69 binaries, 2204 passed, 0 failed, 1 ignored (baseline 2206, two tests removed); doc examples 199/0/4; `run_ubel_build` 76 supported, 7 FFI, 69 refusals, 253 `err_` rejected, 36 `ok_` built, 183 refused; `run_equiv` 159/0 at 64 bits and 159/0 with `-m32` (the `ffi_` programs at -O0, -O2 and ASan+UBSan at both widths); three emitter mutants caught (the `as_ptr` field index, the `as_ptr` address, the `is_null` polarity); the engine demo passes against mid-engine `cb92641` (Rust 1.85.1 scratch copy). Found: with Rust 1.85.1 the test run regenerates `29_string_unicode.ubl` and `ubel_unicode.h` (Unicode 16.0.0 tables, master has 15.0.0); they are not packaged. Not verified: AArch64; the workflow `ubel-engine-demo.yml` for the changed demo; the rule itself (not built); the 28 front-end tests (step 2).
- 2026-12-10 (chat 14): **FFI slice 2b-1: the `c"..."` literal (D30; provisional).** The owner asked how Rust handles C strings and chose "Rust's way": a `c"..."` literal now and an explicit `s.to_cstr()` copy after (2b-2), not every string NUL-terminated. Built: `c"hello"` is a static, NUL-terminated `Ptr<u8>`: a constant, so nothing is allocated and a LOW function may use one; it has the escapes of a plain string, holds UTF-8 as bytes, may span lines and cannot hold a NUL (the NUL escape, any unknown escape and a NUL byte in the source are errors, one error per literal). `c` stays an ordinary name. The lexer has a `c"` trigger and a new file, `cstring_parser.rs`, that reads the rest; the AST has `Literal::CStr`; the parser got an arm and an entry in `can_start_expr`; sema types it `Ptr<u8>`; the interpreter panics with the native-build-only message; the emitter writes one private constant per literal and the value is `ptrtoint` of it at the pointer's width. Delivered as one tarball (`cstring_parser.rs`, `cstring_literal.rs` 12 tests, `cstring_native.rs` 13 tests, the example `ffi_07_cstrings` with its C file, `u_cstr_print`) and one patch (12 edits in 9 code files, the docs), tarball first. Verified on a fresh clone of master `a37dcf7` (the async chat's AS5d included) with the real applier, tarball then patch, 0 errors, all 15 changed or new files `cmp`-equal to the tree that was tested: `cargo build --release` and `cargo test -p ubel_stratum_rd -p ubel_stratum -p ubel_llvm -p ubel_stratum_cli` with 69 binaries, 2206 passed, 0 failed, 1 ignored (`cstring_literal.rs` 12 and `cstring_native.rs` 13 of them); doc examples 199 passed, 0 failed, 4 skipped; `run_ubel_build.sh` 76 supported programs, 7 FFI programs, 69 refusals, 253 `err_` rejected, 36 `ok_` built, 183 refused; `run_equiv.sh` 159 passed, 0 failed at 64 bits and 159 passed, 0 failed with `-m32`, with `ffi_07_cstrings` built at -O0, -O2 and under ASan and UBSan at both widths. 22 mutants of the new code, one at a time (an exact-once change, the file restored after each), run against the two new test files: all 22 caught (three of them did not compile at first, my own malformed mutants, and were rewritten and run again): the trigger, two escapes, the NUL byte, an unknown escape, the line count, the UTF-8 width, reporting the error, the resync, the span, the parser arm, `can_start_expr`, the sema type twice, the interpreter's answer, the room for the NUL and the NUL itself in the constant, the width of the address, the missing emitter arm, a duplicate constant name, the value type and the text. The tests also found two faults in my first versions: the lexer went on inside a bad literal and reported two more errors for the stray characters, and a sema test expected the pointer types in a mismatch message where sema reports the element types. Not verified: AArch64, a `c"..."` in an interpolation hole or a `match` pattern, the formatter, the LSP and editor grammars (they do not know `c"`), the whole suite in `GC_STRESS` mode; `s.to_cstr()`, reading a C string back and the collector's handling of a pointer into the middle of an object are 2b-2. The sandbox has one CPU and restarted twice during this work.
- 2026-12-10 (chat 14): **FFI slice 2a-2, second delivery: the engine demo grows pointers (provisional).** The step 6 demo now calls `mid_ecs_world_set_parent`, `mid_ecs_world_children` (the two-call idiom with `0 as Ptr<u64>`, then a `List<u64>` buffer through `as_ptr()`, the engine's -5 `BufferTooSmall` for a capacity of 2) and `mid_ecs_world_parent` (a one-element list as the out-pointer, -4 `NotFound` for an entity with no parent): 16 lines of output instead of nine, no compiler change. Delivered as one tarball (`world_lifecycle.ubl`, `engine_demo.rs`) and a docs-only patch, independent of each other. Verified on a fresh clone of master `398bee3` with the real applier (the tarball replaced the two files, 0 errors, both equal to the tested tree): `cargo build --release` and `cargo test -p ubel_stratum_rd -p ubel_stratum -p ubel_llvm -p ubel_stratum_cli` with 66 binaries, 2120 passed (2118 before, the two new tests), 0 failed, 1 ignored; doc examples 195 passed, 0 failed, 4 skipped; `run_engine_demo.sh` against the real mid-ecs (engine `59adc3d`, a scratch copy with the two `is_multiple_of` uses replaced for Rust 1.85) passing twice, once on the work tree and once on the fresh clone after the engine was rebuilt from scratch (the library is 15.8 MB with the engine's own profile and 55.7 MB with the sandbox's `LTO=false` override; the 16 lines are the same). The 16 lines were written from the engine's source before the first run and the first run matched them. Twelve mutants of the demo, each run through the script against the real engine: all caught, every one by "output differs"; six mutants of its declarations against `engine_demo.rs`: all caught. Not verified: the workflow on the runners (x86_64 and aarch64), the demo at 32 bits against a real engine (its declares are pinned at 32 bits), `run_ubel_build.sh` and `run_equiv.sh` (no compiler input changed: the demo lives in a folder the sweeps never read, and the other change is a test file). The sandbox has one CPU.
- 2026-12-09 (chat 14): **FFI slice 2a-2: the emitter lowers `Ptr<T>` (D28, D29; provisional).** D29, decided by the owner at the end of chat 13: a pointer may point to a number, a `bool`, another pointer or a handle, and any pointer type may be cast to any other, C style; a struct, an enum, a string, a list, an optional or a function type waits for slice 3. Built: a `Ptr<T>` is an unsigned integer as wide as a pointer, as a handle is (`i64` at 64 bits, `i32` at 32), so a pointer to a pointer or to a handle is one integer too; `xs.as_ptr()` is three instructions (field 2 of the list header, a load, `ptrtoint`) and gives NULL for a list that never held an element; `p.is_null()` is `icmp eq 0`; a `Ptr` is never trapped (not as an extern result, not as a cast), where a handle is; pointer casts cost nothing and the integer casts are the usual ones; printing a pointer, an optional pointer, a pointer to `void`, `short`, a string, a struct, an enum or a list, `as_ptr` on a list of Ubel objects, and a cast between a pointer and `bool` or a float are refused, each by its own words. The parser's D15 spelling check now looks through the type arguments, so `Ptr<int>` is refused in an extern signature (it would be a pointer to a 64-bit integer where C's `int *` is 32 bits). Small decisions of mine, listed in docs/FFI_DESIGN.md section 22 for the owner to overrule: the cast rules, `void`, no optional pointer, the refusal text for printing. Delivered as one tarball (`ptr_native.rs`, 23 tests; the example `ffi_06_buffers` with its C file; `u_ptr_struct`, `u_ptr_print`, `u_ptr_optional`) and one patch (14 edits in `emit.rs`, 1 in `parse_decl.rs`, the docs), tarball first. Verified on a fresh clone of master `fb62f86` (AS5c included) with the real applier, tarball then patch, 0 errors, every changed code file `cmp`-equal to the tree that was tested: `cargo build --release` and `cargo test -p ubel_stratum_rd -p ubel_stratum -p ubel_llvm -p ubel_stratum_cli` with 66 binaries, 2118 passed, 0 failed, 1 ignored (`ptr_native.rs` 23 of them); doc examples 195 passed, 0 failed, 4 skipped; `run_ubel_build.sh` 76 supported programs, 6 FFI programs, 68 refusals, 251 `err_` rejected, 36 `ok_` built, 181 refused; `run_equiv.sh` 157 passed, 0 failed at 64 bits and 157 passed, 0 failed with `-m32`, with `ffi_06_buffers` built at -O0, -O2 and under ASan and UBSan at both widths. 36 mutants of the new code, one at a time (an exact-once change, the file restored after each), run against `ptr_native.rs`: 30 caught and 6 survived, and all 6 are equivalent, not missed: five guards that stand behind another check which stops the same programs (the pointee check of `list_as_ptr` behind sema's, and sema's behind `list_as_ptr`'s; the pointee check in `ty_of_sema`; the receiver check of `is_null`, which sema has already made for any receiver that is not a pointer; the unresolved-pointee arm, which no program reaches because a `List.new()` whose element type is unknown is refused first) and `Ptr<A, B>`, which sema stops with TYPE-108 before the emitter sees it. The mutants that matter were caught by the test that names them: the array field of `as_ptr`, the width, the NULL comparison, every pointee rule, every cast rule (each of the four conditions of the guard has its own mutant), the print and optional refusals, the two traps that must not be there, and the parser's look through type arguments. Not verified: AArch64 for pointers (the engine workflow covers handles only), the engine demo with a pointer (the next delivery), the whole suite in `GC_STRESS` mode, a glibc older than 2.34, macOS, Windows and wasm32; the two sema `<unknown>` gaps (a pointer read through a `&Struct` parameter or inside `with arena` prints as a number and converts to a float) are documented, not fixed. The sandbox has one CPU, so each build took several minutes.
- 2026-12-07 (chat 13): **FFI slice 2a-1: `Ptr<T>`, a raw C pointer, in sema (D28; provisional).** The owner decided, one question at a time: a C pointer is written `Ptr<T>` (over marshalling by the Ubel type and over Rust spelling), it is made by `List<T>.as_ptr()` as a real sema builtin with methods (over a cast in the emitter alone), and any `Ptr<T>` may be NULL, raw C style. Checked first: Ubel has no raw pointer (safe references, arrays, slices and `InlineList` only, none lowered natively), and sema turned any unresolved generic name into `Unknown`, so `Ptr<u8>` used to be accepted unchecked. Core only: `SemaType::Ptr`, `Ptr<T>` as a builtin name, `List<T>.as_ptr()`, `ReceiverKind::Ptr` with `is_null()`, the `unify`, `substitute` and `zonk` arms, the two arena-borrow helpers, an interpreter message; 20 anchored edits over 5 files, one new file (`ptr_methods.rs`) and `tests/ptr_type.rs` (17 tests). The compiler listed only 4 places that needed an arm; the `unify` arm was found by a test (two `Ptr<u32>` were a mismatch of `Ptr<u32>` with `Ptr<u32>`) and the rest by mutants. Mutants of the new code: 18, 17 caught and one survivor that no test can see: the lifetime count of rule R2 for a pointer, which R3 and R4 make unreachable (an equivalent mutant, kept because the match is exhaustive). Checked on a fresh clone of master `0afe9a9` with the tarball and then the patch through the real applier: cargo test on the four packages 64 binaries, 2059 passed, 0 failed, 1 ignored; doc examples 193 passed; `run_ubel_build.sh` 76 supported programs equal `ubel run`, 5 FFI programs print their `// out:` lines, 65 intentional refusals, 249 `err_` rejected, 36 `ok_` built, 179 refused (no fixture of this step; the counts moved with the traits chat's); `run_equiv.sh` 153 passed, 0 failed at 64 bits and 153 passed, 0 failed with `-m32`. The emitter is unchanged, so the extern programs still refuse a `Ptr` ("generic types"); 2a-2 lowers it. Not verified: anything native (nothing is lowered), the whole workspace on a Rust other than 1.85.
- 2026-12-07 (chat 13): **FFI step 6c: the engine workflow passed on both runners.** The owner applied step 6b and ran `ubel-engine-demo.yml` again (run #2, master `516a2b5`, engine `b1a19c1`, runner Rust 1.100.1): it passed on x86_64 and on aarch64, each in about a minute, with the demo's nine lines equal on both; `libmid_ecs.a` was 8.5 MB and 9.0 MB. A Ubel program has now called the real `mid-ecs` on two architectures, and a handle has crossed to C on AArch64. Docs only (this entry, the status of step 6 and D24, a subsection in FFI_DESIGN section 20). Still not verified: a glibc older than 2.34, any system but Ubuntu, the engine on Rust 1.85 without the local change, the engine demo under the sanitizers. The Node deprecation warnings of `actions/checkout@v4` and `actions/upload-artifact@v4` are still there.
- 2026-12-07 (chat 13): **FFI step 6b: the first run of the engine workflow, and what it found.** The owner ran `ubel-engine-demo.yml` on `a5f27f7` against the engine at `b1a19c1`. On x86_64 and aarch64 the engine built (runner Rust 1.100.1, `libmid_ecs.a` 8.5 and 9.0 MB) and rustc named `-lgcc_s -lutil -lrt -lpthread -lm -ldl -lc` on both; the script then failed on both, saying the demo did not declare the library "c": the workflow sets `CARGO_TERM_COLOR=always` and an escape code followed `-lc` in the note the script parses. Reproduced here by setting the same variable, then fixed in `run_engine_demo.sh`: cargo is run with `CARGO_TERM_COLOR=never` and escape sequences are stripped from the note whatever turned them on. The cause of the miss was that no test ran the script: `tests/engine_demo.rs` now has 8 more tests that run it with a fake `cargo` (it prints the note, coloured or not, or fails) and a fake `ubel` (its program prints the demo's `// out:` lines): 15 in all. Hand mutants of the script against them: 11, all caught (among them the removal of the escape strip, caught by the coloured-note test, which is the original bug). Checked on a fresh clone of master `a5f27f7` with the tarball and then the patch through the real applier: cargo test on the four packages 62 binaries, 1984 passed, 0 failed, 1 ignored; doc examples 187 passed; the script run again from that clone against the real engine with `CARGO_TERM_COLOR=always` and passed. Not re-run: `run_ubel_build.sh` and `run_equiv.sh` (nothing they read changed: a script, a test file and docs). Not verified: the workflow on a runner after the fix, so the linking and the program on a runner are still unverified. Left alone: the Node deprecation warning of `actions/checkout@v4` and `actions/upload-artifact@v4`, which the other workflows share.
- 2026-12-06 (chat 13): **FFI step 6: a Ubel program against the real mid-ecs (D24 stage 3, D27; provisional).** The owner decided, one question at a time: the demo and its script live in this repository (one tarball; the workflow checks the engine out), and the demo declares the engine's system libraries itself with `@link`. No compiler change: new files only. `crates/ubel_llvm/engine/world_lifecycle.ubl` (the world lifecycle: new, three spawns, despawn, `is_alive`, a second despawn, count, change tick, free; nine `// out:` lines, no entity numbers), `scripts/run_engine_demo.sh` (builds the engine with `cargo rustc -p mid-ecs --release --lib --crate-type staticlib -- --print native-static-libs`, checks that the demo declares every library rustc names, runs `ubel build ... -- -L<dir>`, runs the program and diffs its output; exit 0, 1 or 2), `tests/engine_demo.rs` (7 tests that need no engine) and the workflow file `ubel-engine-demo.yml` (manual dispatch, x86_64 and aarch64, uploaded by hand). Measured: the real `mid-ecs` builds on the sandbox's Rust 1.85 once `is_multiple_of` is replaced by a remainder test in two places of `mid-collections/src/ffi_span.rs` (a scratch copy; about a minute, 15.8 MB), rustc names `-lgcc_s -lutil -lrt -lpthread -lm -ldl -lc`, and the demo linked and printed its nine lines against it. The script's failure paths were run by hand: a wrong expected line, a missing `@link`, an extra one (harmless), a library that does not exist (the linker's error is shown), a program that stops on a NULL handle (its stderr is shown), an engine that does not build (the compiler's error is shown), and six start-up errors (exit 2). Checked on a fresh clone of master `757cbd5` with the tarball and then the patch through the real applier: cargo test on the four packages 62 binaries, 1976 passed, 0 failed, 1 ignored; doc examples 187 passed; `run_ubel_build.sh` 76 supported programs equal `ubel run`, 5 FFI programs print their `// out:` lines, 65 intentional refusals, 247 `err_` rejected, 36 `ok_` built, 177 refused (the same as after step 5: no compiler code changed); `run_equiv.sh` 153 passed, 0 failed at 64 bits and 153 passed, 0 failed with `-m32`; the script then ran again from that clone against the real engine and passed. Hand mutants of the demo against its tests: 11, all caught. Not verified: the workflow on a runner, a glibc older than 2.34, any system but Ubuntu, the engine at another commit (it ran against `5577e92`), the real engine on Rust 1.85 without the local change.
- 2026-12-05 (chat 13): **FFI step 5: `extern type` handles (D21, D22, D26; provisional).** The owner decided, one question at a time: a handle lives anywhere an integer can (locals, parameters, results, struct fields, list elements), `as` works in both directions (C style), `0 as Counter` stops the program like a NULL result from C, and printing is refused, as Rust refuses `Display` on a raw pointer (the owner asked what Rust does before deciding). `emit.rs` only (no core, rd_parser or driver change): the emitter keeps the `extern type` names in a set and lowers a value of one as an unsigned integer as wide as the pointer (`handle_ty`, from `Target.ptr_bits`); an extern fn with a handle result gets a NULL check after each call (`ubel_panic`, exit 1) and so does a cast to a handle (`null_trap`); `Counter {}`, an attribute on an extern type, `Counter?` anywhere (written or inferred, as `pop` gives) and printing a handle or a list of handles are refused with their own messages. New: `ffi_05_handle.ubl` and `.c` (a malloc'd C struct made, used through a struct field and a list, compared, cast to an integer and back, and freed; the same source and C file pass at 64 and at 32 bits), `tests/extern_handles.rs` (17 tests: the IR at both widths, the checks, the zero extension at 32 bits, the refusals by their own words, build and run for a round trip at 64 and 32 bits, a NULL result and `0 as Counter`), `u_extern_type.ubl` re-aimed at printing a handle, `u_extern_type_literal.ubl` and `u_extern_optional.ubl`, and the first test of `extern_refusal.rs` re-aimed (a bare `extern type` compiles now). Checked on a fresh clone of master `6d0503a` with the tarball and then the patch through the real applier: cargo test on the four packages 61 binaries, 1969 passed, 0 failed, 1 ignored; doc examples 187 passed; `run_ubel_build.sh`: 76 supported programs equal `ubel run`, 5 FFI programs print their `// out:` lines, 65 intentional refusals, 247 `err_` rejected, 36 `ok_` built, 177 refused; `run_equiv.sh` 153 passed, 0 failed at 64 bits and 153 passed, 0 failed with `-m32`. Hand mutants of the new code: 19, 19 caught and 0 surviving (a first round of 28 on an earlier version left 9 alive: six were arms for wrapper types and a second `ty_of_sema` case that no program reaches, which were deleted, and three were gaps that got tests (zero extension at 32 bits, a LOW and a MID function, a closure that returns a handle); the 19 of the code that remains are all caught). Found on the way, not fixed: sema gives no type to a field read inside `with arena` or through a `&Struct` parameter, so `println(p.h)` there is not refused (docs/FFI_DESIGN.md section 17); the `let` statement ignores an annotation the emitter cannot lower unless the value is `List.new()`, so `let m: Counter? = c` needed its own check. `ffi_05_handle` also passes under ASan+UBSan in `run_equiv.sh` and, by hand, with `UBEL_GC_STRESS=1` (5 collections for its 5 allocations) at both widths. Not verified: the real engine crates, aarch64, macOS, Windows and wasm32, the whole suite in `GC_STRESS` mode.
- 2026-12-02 (chat 12): **FFI step 4a: target widths, pointer-width `usize` and `isize` (D16, D17; provisional).** The owner decided D25 first (C's `long` as `c_long` and `c_ulong`, a real target-dependent sema type, built later as 4b; docs/FFI_DESIGN.md section 15 holds the measurements: a C `long` is 32 bits on 32-bit targets and on 64-bit Windows, `as` wraps, a full integer type is about 60 sites in 12 files), so step 4 was split: 4a is the target plumbing D16 and D17 already decided. New `ubel_llvm::Target { ptr_bits, long_bits }`, `compile_for(source, &target)` and `target::query`, which asks the compiler for `__SIZEOF_POINTER__` and `__SIZEOF_LONG__` with only the target-changing flags; the driver uses the answer, `ubel-llvm emit` takes `--ptr-bits` and `--long-bits`, and `run_equiv.sh` asks clang the same way. `usize` and `isize` are 32 bits natively when the pointer is, in extern signatures too (C's `size_t` and `ptrdiff_t`); a literal that does not fit is refused there; sema and the interpreter still model 64 bits. One sema edit: a literal in an `isize` context is recorded like `usize` (found by the first `-m32` emit: `b + 1` lowered the literal as 64-bit). New: `62_usize_width.ubl` (an equivalence example), `ffi_04_size` (C's `size_t` and `ptrdiff_t` at both widths); `u_extern_usize.ubl` was re-aimed at a list, and `35_int_misc.ubl` passes 10^6, not 10^12, to its `usize` closure maker and never wraps a `usize`. Two deliveries, tarball first, then the patch. Verified on a fresh clone of master 0ac1b31 with the real applier: cargo test on the four packages 60 binaries, 1952 passed, 0 failed (`target_width.rs`: 20); `run_ubel_build.sh`: 76 supported programs equal `ubel run`, 4 FFI programs print their `// out:` lines, 63 intentional refusals, 247 err_ rejected, 36 ok_ built, 177 refused; `run_equiv.sh` 150 passed, 0 failed at 64-bit and 150 passed, 0 failed with -m32; `check_doc_examples.py` clean: 187 passed, 0 failed. Mutation testing by hand: 29 mutants of the new target, emitter, sema, CLI and driver code, all caught by tests (the first run was void: the sandbox disk was full and every mutant failed to link; the survivor of the second, a wrong default in `compile`, got a test). Three misses of mine were found by the suites before my own tests: the second mapping of `usize` (`ty_of_sema`, found by example 35 at -m32), an array literal in the new example, and an `int` result in the re-aimed `u_extern_usize.ubl` whose test had passed for the wrong reason; each is pinned now. Not verified: macOS, Windows and wasm32 builds, ARM, GC stress with ASan and langbench. Still open: step 4b, and whether `c_long` may be written outside extern signatures.
- 2026-12-01 (chat 12): **FFI step 3b: `@link`, the argument order and the `ffi_` category (D23, D24; provisional).** The driver now puts the `--` arguments after the sources (GNU ld resolves a library only against what it has already seen, so a `libfoo.a` or `-lfoo` before them failed with an undefined reference) and, after them and `-o`, one `-l<name>` per `@link("name")`, then `-lm`. The emitter collects `@link` from the externs (one string, valid on an `extern fn` only, once per name, declaration order, names checked) and writes `; ubel-link: name` lines at the top of the IR; `driver::link_libs` reads only that leading comment block. `run_equiv.sh` mirrors the order and reads the same lines. New: the `ffi_NN_name.ubl` category (expected output in `// out:` comment lines, a sibling `.c` built in the same clang run, so -m32, the sanitizers and the GC stress apply to it), swept by `run_equiv.sh` at -O0, -O2 and under ASan and UBSan and by `run_ubel_build.sh` through the real `ubel build -- file.c`; three examples (`ffi_01_scalars` with a C file, `ffi_02_libc`, `ffi_03_link`). Two deliveries, tarball first, then the patch. Verified on a fresh clone of master 3c4f0e4 with the real applier: cargo test on the four packages 58 binaries, 1882 passed, 0 failed (`ffi_link.rs`: 12, with a real static library built by `ar`); `run_ubel_build.sh`: 75 supported programs equal `ubel run`, 3 FFI programs print their `// out:` lines, 63 intentional refusals, 245 err_ rejected, 36 ok_ built, 175 refused; `run_equiv.sh` 148 passed, 0 failed at 64-bit and 148 passed, 0 failed with -m32; `check_doc_examples.py` clean: 183 passed, 0 failed. Mutation testing by hand: 21 mutants of the new driver and emitter code, 20 caught by tests the first time; the survivor (the protocol accepted `; ubel-link:name` without the space) got a test line and is caught. Not verified: macOS, lld and ld64 (they take any order, so the ordering fix shows only on GNU ld), GC stress with ASan and langbench, ARM, the new build tests at -m32. Known limit: `c` and `m` are linked anyway, so no example fails for want of the `$libs` expansion in `run_equiv.sh`; the driver's is pinned by a real static library in `ffi_link.rs`. The `-m32` run found two of my own examples wrong: `labs` takes a C `long`, 32 bits at -m32, so the `i64` declaration printed garbage; they use `llabs` now, as does the run test (a 32-bit host such as Termux would have failed it). Still open: step 4 (`usize`, pointer width), and whether C's `long` and `size_t` get target-following names.
- 2026-12-01 (chat 12): **FFI step 3a: scalar `extern fn` compiled natively (D14, D15, D18; provisional).** The owner confirmed D18 (implicitly LOW) and chose D15 option B: extern signatures may also spell `float` and `double`, which mean C's, so `cbrt(27.0)` needs no cast with a `double` parameter. Step 3 was split to keep deliveries small: 3a is the emitter, 3b the driver (`--` arguments after the sources, `@link`, the `ffi_` category). In 3a the parser refuses the ambiguous integer names in an extern signature (`int`, `long`, `uint`, `ulong`, `short`, `ushort`, `byte`, `ubyte`: PARSE-004, with the spelling to write). The emitter gives `Sig` an optional C symbol, declares each extern once (`signext` or `zeroext` on `i8`, `i16`, `u8`, `u16` and `bool`, at the declaration and at every call), calls it by its symbol, honours `@link_name`, refuses names starting `ubel_` or `llvm.` and anything that is not a C identifier, requires externs that share a symbol to agree, and lowers `unsafe { }` as a statement (a block) and as an expression (statements, then a last expression as the value). Refused for now: strings, structs and the rest in a signature (slices 2 to 5), `usize` and `isize` (step 4), and an `unsafe { }` statement as the last statement of a function that gives a value (`ubel run` returns its value, native code would fall off the end). `u_extern_fn.ubl` was re-aimed at the string refusal; `u_extern_usize.ubl` and `u_unsafe_tail.ubl` are new; step 2's `u_unsafe_expr.ubl` was re-aimed at the one unsafe expression still refused (it returns before its value) because 3a compiles the plain one, which is now the equivalence example `61_unsafe_blocks.ubl` (I missed that until `run_ubel_build.sh` failed on it). Two deliveries, tarball first, then the patch. Verified on a fresh clone of master 09e406e with the real applier: cargo test on the four packages 57 binaries, 1870 passed, 0 failed (the new files: `extern_types.rs` 8, `extern_calls.rs` 23, `extern_refusal.rs` 5); `run_ubel_build.sh`: 75 supported programs equal `ubel run`, 63 intentional refusals, 245 err_ rejected, 36 ok_ built, 175 refused; `run_equiv.sh` 145 passed, 0 failed at 64-bit and 145 passed, 0 failed with -m32; `check_doc_examples.py` clean: 183 passed, 0 failed. Mutation testing by hand: 38 mutants of the new parser and emitter code, all caught by tests. Two of my own tests were wrong first (glibc's `cbrt(27.0)` is 3.0000000000000004, so the run test uses `fabs` and `hypot`), and a closure clause in the tail check could never change a result and was removed. Not verified: GC stress with ASan and langbench (programs without externs emit the same IR), ARM, a `-m32` run of the new build-and-run tests (they use the host width), Rust other than 1.85. Still open: step 3b.
- 2026-11-30 (chat 12): **FFI step 2: the unsafe rule for `extern fn` (decision D19, provisional).** The owner confirmed the spelling (`extern fn` needs an unsafe context, `safe extern fn` does not) and chose, after seeing the three ways to do it, a new AST node for `unsafe { }` in expression position: the parser had been turning `let a = unsafe { labs(-3) }` into a plain block, so sema could not tell it from `{ labs(-3) }`. `ExprKind::Unsafe(&Block)` is walked like `Block` by name resolution, type inference, the tier check, the three opacity lists (facts, outlives, move), the visitor, the interpreter and the task-origin walk; the emitter refuses it (`u_unsafe_expr.ubl`). `DefKind::Function` gets `needs_unsafe`; `tier_check.rs` counts enclosing unsafe blocks and reports any mention of such a function at depth 0 as TIER-018 (the new code; docs/DIAGNOSTICS_RULES.md, web errors page). Any mention counts, not only a call (a pipe stage is a call without parentheses). The context is lexical: a closure inside an unsafe block inherits it (provisional, as in Rust), a plain block is not one. Ubel has no nested function items, so nothing resets the counter. Two deliveries, tarball first (new fixtures, `extern_unsafe.rs`, `u_unsafe_expr.ubl`), then the patch. Verified on a fresh clone of master 5a20202 with the real applier: cargo test on the four packages 55 binaries, 1838 passed, 0 failed (`extern_unsafe.rs`: 22); `run_ubel_build.sh`: 74 supported programs equal `ubel run`, 61 intentional refusals, 243 err_ rejected, 33 ok_ built, 177 refused; `run_equiv.sh` 142 passed, 0 failed at 64-bit and 142 passed, 0 failed with -m32; `check_doc_examples.py` clean. Mutation testing by hand, one exact-once mutant at a time: 22 mutants, of which 4 survived the first run (a bounds check nothing can observe, removed, and three walkers my tests did not reach, one test each: the task-origin walk and the facts and outlives opacity lists) and 1 did not compile; the final 20 are all caught, 17 by tests and 3 by the compiler. Not verified: GC stress with ASan and langbench (runtime and generated code untouched), ARM, Rust other than 1.85. Findings: nested `fn name() ...` inside a block does not parse (`fn` starts a closure); a tail `unsafe { e }` is the statement form and has no value, and sema accepts a function whose body ends that way (no missing-result check); borrow, move and outlives checks do not look inside a block-valued expression, so not inside `unsafe { }` in expression position either (the statement form is checked). Still open: D15 (float literals), D18 (confirm implicit LOW).
- 2026-11-29 (chat 11): **FFI design (D13 to D24, provisional) and step 1 of its build: the `extern` syntax.** The owner chose the design in a question-by-question discussion before any code; the decisions are in docs/FFI_DESIGN.md (new) and LLVM_ROADMAP.md D13 to D24: `extern fn` per function (a block form later), `@link_name` and `@link`, width-explicit types in signatures, `usize` and `isize` pointer-width everywhere (the driver asks clang for the width), Rust's safety rule (`safe extern fn`), `ubel run` refusing, opaque handles as `extern type` with `T?` for NULL, and tests as Rust tests plus an `ffi_` example category plus a real-engine demo workflow. Step 1 builds the syntax only. `extern` is a keyword (core lexer, 3 files); rd_parser reads `extern fn`, `safe extern fn` and `extern type` and desugars them to a LOW function with an empty body and to an empty struct, both marked by an attribute named `extern` that user code cannot write; the interpreter refuses an extern program before it runs anything; the native backend refuses it with 'not supported yet' (so a body-less function is never built as one that traps). Sema needed no change. Found on the way: the lexer is in core, not rd_parser (the chat 10 handover said rd_parser only); a result type has no arrow and `fn(...)` is itself a type, so a declaration without a result swallowed the `fn` of the next item, and a result must now start on the line of the `)`; `fail` is a keyword; a float literal is a `double` and `f64` is a separate sema type, so under D15 a float argument needs `as f64` (an open question in D15); `i64!` is a `TypeKind::Fallible`, not `ReturnType.is_fallible` (a test found that my check missed it); the driver puts `--` arguments before the sources, which GNU ld rejects for libraries (tried with gcc and ld 2.42, not through `ubel build`); `usize` is 64-bit on every target today; and the mid-math C surface is mostly small structs passed by value (7% of the engine's 1601 exports have an all-primitive signature), which corrects the handover. Verified on a fresh clone of master f5c8484 (which includes AS4b) with the real applier: cargo test over the four crates 1771 passed, 0 failed, 1 ignored (new: 25 parser tests in `extern_decls`, 4 backend tests in `extern_refusal`); `run_ubel_build.sh` 74 programs equal to `ubel run`, 60 refusals on purpose (58 and the 2 new `u_extern_*`), 233 `err_` rejected (217 on the chat 10 master, 4 from AS4b, 12 new), 33 `ok_` built and 174 refused (170, 2 from AS4b, 2 new); `run_equiv.sh` 141 passed, 0 failed at 64-bit and with -m32. Mutation testing by hand: 29 mutants of the new parser, interpreter, lexer and emitter code; 25 were caught at once and 4 survived (an entry in a recovery list, the import recovery, the keyword table, an explicit diagnostic); tests were added for each and all 29 are caught now. Not verified: GC stress and the langbench chain (the runtime and the generated code are untouched), anything on ARM, the crates that need a newer Rust, and the LSP and editor grammars (they do not know `extern`).
- 2026-11-27 (chat 10): **Big arena chunks are kept for reuse (decision D12, provisional).** The owner chose to adopt it. `ubel_rt.c`: when an arena ends, its chunks of 1 MiB or more (up to four in all) are kept instead of freed, and a new arena takes one only if its size is exactly the size it asks for; `UBEL_ARENA_CACHE=0` turns it off; `ubel_arena_big_reuses()` is a test and statistics hook (`ubel_rt.h`). Why: the arena benchmark spent three quarters of its time in the kernel (820,635 page faults, a fresh 512 MB chunk mapped and unmapped every round). Result in the sandbox: 1.01x of Rust (497.6 ms against 494.4 ms), from 5.2x, with 12,363 faults; peak memory 49.9 MB against 34.0 MB. `rt_gc_test.c`: two new tests (19 in all): reuse and its limits (exactly 1 MiB is kept, 16 bytes less is not, another size is never served, the cap is four, the same chunk comes back) and the off switch. Verified on a fresh clone of master 5f6160b with the tarball ubel-llvm-zzchunk-19 applied by the real applier: core lib 232, ubel_llvm 6 unit and 19 integration, the CLI suites and doc-tests ok; `run_equiv.sh` 139 passed and 0 failed at 64-bit and with `-m32`, the runtime tests 19 and 0 failed at -O0, -O2 and under ASan and UBSan on both widths; `run_ubel_build.sh` 74 supported programs, 58 intentional refusals, 217 `err_` rejected, 33 of 203 `ok_` built (unchanged); GC stress 1 with ASan and UBSan on the arena fixtures and the benchmark; langbench `--size small` correct, ubel-mid included. A kept chunk holds stale bytes, so a throwaway experiment treated every arena chunk as cacheable, filled each reused one with 0xA5 and ran the equivalence suite: every example result was unchanged (the only failures were the new cap test objecting to the experiment's own constants). Mutation testing by hand, 11 mutants of the cache (reuse off, any larger chunk, cap off by one, the 1 MiB boundary at install and at destroy, the knob ignored, the knob ignored at destroy, the counter, the size count, the chunk left in the list, nothing put back): all caught. Not decided: a cap on retained bytes, giving kept chunks back under memory pressure, serving a request from a larger chunk, thread safety (the cache is as unsynchronised as the 64 KiB one). Not verified: the hosted runner, ARM, macOS, Termux.
- 2026-11-26 (chat 10): **D1 v2, first step: sema tags the result of a MID call, and the native backend lends enums.** The owner chose D1 v2 and then, shown that tagging makes passing an arena value by value (`check(make(depth))`) a sema error, chose that callees must borrow with `&T`. Two deliveries, in this order: the tarball ubel-llvm-zmidref-18 (`emit.rs`: a reference to an enum is the enum's own pointer, as for a struct, both as the type `&Enum` and as the expression `&e`; the arena benchmark and fixture 55 lend with `&`; fixture 60; five core fixtures) and then this patch (`type_infer.rs`: `tag_mid_call_result`, 2 edits). Effect: the escape reproduced in the stage-1 entry is rejected with TIER-004, and a call to a user-defined `@tier(mid)` function that returns a struct or an enum, written inside `with arena`, is tagged with that block's arena. Fixtures: `err_arena_mid_result_escape`, `_enum_escape`, `_by_value`, `ok_arena_mid_result_borrow`, `ok_arena_low_result_untagged` (the three `err_` ones are accepted until this patch is applied). Verified on fresh clones of master 57e931a, first with the tarball alone and then with the patch: with the tarball alone: ubel_llvm 6 unit and 19 integration tests, `run_equiv.sh` 139 passed and 0 failed, `run_ubel_build.sh` 74 supported programs equal to `ubel run` and 58 intentional refusals, and only the three new `err_` fixtures reported as accepted (they need this patch); with the tarball and this patch: core lib 232, ubel_llvm 6 unit and 19 integration, the CLI suites and doc-tests ok, `run_equiv.sh` 139 passed and 0 failed at 64-bit and with `-m32`, `run_ubel_build.sh` 74 supported programs equal to `ubel run`, 58 intentional refusals, 217 `err_` rejected, 33 of 203 `ok_` built (32 of 201 before: the new `ok_arena_mid_result_borrow` builds and the new `ok_arena_low_result_untagged` is refused for LOW); GC stress 1 with ASan and UBSan on fixtures 55 to 60, the borrowing benchmark and the list, optional and arena-scan examples; langbench `--size small` correct for every installed language, ubel-mid included. A prototype of the tagging changed no `ok_` or `err_` fixture and no example program outside the fixtures. Mutation testing by hand: 7 mutants of the new code, all caught: the enum reference type and the enum borrow refused again (fixture 55), the tagging hook removed, enums only, structs only, and every result tagged (the three `err_` fixtures and fixture 57), and the MID-only check removed, which survived until `ok_arena_low_result_untagged` was added (MID may call LOW, and a LOW result is not arena memory). Not covered: a MID function that returns an optional or a list of such values (`Node?`) is still untagged; HIGH code cannot reach these functions. Not verified: the hosted runner, ARM, macOS, Termux.
- 2026-11-25 (chat 10): **Stage 1 of D10: a MID function that allocates outside `with arena` takes its caller's arena.** The owner chose to build stage 1 (a hybrid with the hidden parameter as the default; all provisional). `emit.rs`: such a function gets a hidden first parameter `ptr %arena.in`, kept off the function's arena stack so `return`, `break` and `continue` destroy only the arenas it opened; a call passes the innermost open arena, or this function's own when none is open; a call with no arena at all (from HIGH, from `main`) is refused with the callee's name; the caller marks the arena scannable whenever it passes it on. Which functions take it is found by emitting to a fixed point (`emit_program` repeats `emit_pass` until the set stops growing). Allowed there now: structs, enum payloads, capturing closures, string `+` and builds by method, lists, `for` over a list and boxed optionals. Still refused: `main`, a closure body, an interpolated string, LOW. Fixtures 55 to 59 (equal to the interpreter), `u_mid_main_arena`, `u_mid_closure_body`, and the five old outside-`with arena` refusals re-aimed (a HIGH caller with no arena). `binarytrees_arena.ubl` builds natively. Verified on a fresh clone of master 603fef8 with the tarball applied by the real applier: core lib 232, ubel_llvm 6 unit and 19 integration, doc-tests ok; `run_equiv.sh` 138 passed, 0 failed at 64-bit and with `-m32`; `run_ubel_build.sh` with the committed tables: 73 supported programs equal `ubel run`, 58 intentional refusals, 214 `err_` rejected, 32 of 201 `ok_` built (the same as before, so no `ok_` fixture is newly unlocked); GC stress 1 with ASan and UBSan on fixtures 55 to 59 and the list, optional and arena-scan examples; langbench `--size small`: every installed language correct, ubel-mid included. Mutation testing by hand, 19 mutants of the new code: 17 caught at once; one survivor is equivalent (passing the outermost instead of the innermost arena changes where an object lives, which no output shows); one (no scan mark at the call site) survived the first fixture 58, which was rewritten (the callee builds the string, 1,500,000 churn iterations) and now catches it in a normal run at -O0 and -O2. Known hole: sema does not tag the result of such a call (D1 v2), so an arena value can leave its block through one; see Tier lowering. Finding: the first sandbox number for the arena benchmark was 5.2x of Rust and no faster than Ubel HIGH, with 1.9 s of 2.6 s in the kernel (820,635 page faults from a fresh 512 MB chunk per round); retaining one big chunk took it to 0.40 s (experiment, not delivered; see LANGBENCH.md). Not verified: the hosted runner, ARM, macOS, Termux, the Go, C#, Zig and Odin rows (not installed in this sandbox).
- 2026-11-24 (chat 10): **First benchmarks on a GitHub-hosted runner.** The `Language benchmarks` workflow ran by hand on master `bc6f861` (run #1, both jobs green in 9 min 45 s, `bench` input, best of 10, AMD EPYC 7763 with 4 CPUs, clang 21.1.8, .NET 11, Go 1.26, Zig 0.13, Odin dev-2026-11); the tables and a comparison with the sandbox numbers are in `langbench/LANGBENCH.md` (documentation only, no code changed). The runner is quiet: on compute the median is within 0.6% of the best (C# on fannkuch-redux 1.5%) and the two jobs agree within 0.3%. Compute: Ubel is 1.22x of the fastest as the report computes it (1.21x from the unrounded times), the same as in the sandbox; level with C on spectral-norm, and about 1.23x and 1.25x of C on n-body and fannkuch-redux although both go through the same clang, so the place to look is the IR Ubel emits for those loops (not investigated). GC: Ubel HIGH takes 1.73x of C#'s time with all cores free and 1.32x pinned to one core (1.14x in the sandbox), is faster than Go in both, and peaks at about 27% of C#'s memory. Arena: Ubel MID still cannot run; Zig and Odin took 1.67x and 3.36x of Rust here (1.01x and 1.80x in the sandbox), cause not investigated, and the Rust program uses 8-byte index nodes against 16-byte pointer nodes in Zig and Odin, so that track compares program designs and not only allocators. Manual: C 1.00x, C++ 1.08x, Rust Box 1.22x (Rust was level with C in the sandbox). Not verified: a second run (variance between runner machines), ARM, macOS, Termux, the cause of any gap above.
- 2026-11-22 (chat 9): **Benchmarks by memory tier, a workflow to run them, and sema binds the element type from `push`.** `crates/ubel_llvm/langbench/` now has four tracks (`tracks.txt`): `compute` (n-body, spectral-norm, fannkuch-redux: Ubel, C, Rust, C#, Go), `gc` (binary-trees: Ubel HIGH against C# and Go), `arena` (binary-trees with every tree in an arena: Ubel MID against Zig, Odin and Rust) and `manual` (binary-trees with `malloc`/`free`, `new`/`delete` or `Box`: Ubel LOW against C, C++ and Rust). `run.sh` builds every language, checks every output against one expected output, times best of N (optionally pinned to one core with `--pin`), and writes `summary.md`, `results.tsv` and `status.tsv`; a language or tier that cannot run is a row with the reason instead of a failure (Ubel MID shows the emitter's refusal, Ubel LOW has no program yet). `install_tools.sh` installs the toolchains on Ubuntu (Zig 0.13 from PyPI, Odin from the GitHub release). The workflow `.github/workflows/langbench.yml` (uploaded by hand) runs it on a hosted runner, once with all cores and once pinned to one, and puts the tables on the run summary. First numbers are in `langbench/LANGBENCH.md`: on a shared one-core VM, best of 5, Ubel HIGH is about 1.14x C# and well ahead of Go on binary-trees, Zig and Rust are level on the arena program, Odin is about 1.8x (about 5x with its virtual-memory arena, which locks per allocation and zeroes on `free_all`), and the compute geometric mean is 1.22x of the fastest for Ubel. Sema now binds the element type of an untyped list from the first `push` (decided 2026-11-22): `bind_list_elem_from_push` in `type_infer.rs`, only when the element type is still an unbound variable, so nothing accepted before is rejected; `ok_imports` now builds natively and equals the interpreter, 32 of the 199 `ok_` fixtures build (31 before), `ok_collections_high` and `ok_linqerizer_group_by` move on to Dictionary, and `ok_import_std_isolated` stays refused because its pushed value (`sqrt(9)`) has no type sema knows. Example `u_list_untyped` was re-aimed at a list that is never pushed to, which is refused with and without the patch. Checked on fresh clones of master `2f2bb72` with the real applier: with the tarball alone the cargo tests pass (`ubel_llvm` 6 + 19, core 231), `run_ubel_build.sh` gives 68 supported programs, 56 intentional refusals, 31 `ok_` built and 168 refused, `run_equiv.sh` 131 passed, 0 failed, and `langbench` prints the expected output in every language that is installed here; with the sema patch added (core 232 tests, including the new regression test, which fails without the call) 32 `ok_` built and 167 refused, and `run_equiv.sh` 131 passed, 0 failed at 64-bit and at -m32. Not verified: the workflow has never run on a GitHub runner (it passes actionlint, and `install_tools.sh` was run from a clean environment in the sandbox but not on a hosted runner), `run.sh` on macOS or Termux, ARM, the effect of pinning on a hosted runner, Zig or Odin versions other than 0.13 and dev-2026-11. Delivery note: cargo can treat a freshly cloned tree as up to date when its files are older than a build already in a shared target directory, so a verification clone built into a shared target must have its sources touched first (a chain of mine silently tested the wrong sources once because of this).
- 2026-11-21 (chat 9): **Tail values, and the first cross-language benchmarks.** Writing binary-trees found that a function ending in an `if` or a `match` compiled and then stopped natively (see Findings); fixed in `lower_body` with example 54, `u_tail_if_no_else`, `u_tail_elif_no_else` and one integration test. 9 hand mutants of the fix: all caught after two rounds (a second `elif` fixture, and cases for branches that mix a value and a `return`). New: `crates/ubel_llvm/langbench/` (n-body, spectral-norm, fannkuch-redux and binary-trees in Ubel, C, Rust and C#, with `run.sh`, `timeit.c` and `LANGBENCH.md`, which has the method and the first numbers: on a shared one-core VM, best of 5, Ubel is 1.03x to 1.38x C, geometric mean 1.19x; Rust 0.97x, C# 1.07x). The sema patch that resolves inference variables in expr_types is applied on master; it moved 5 of the 9 fixtures that were refused for an untyped `List.new()` on to their next feature (4 remain, see Findings). The phone reports `armv8l`, and the `ubel-android-armv7` artifact ran fine on it. Checked on a fresh clone of master `687ec29` with the real applier: the cargo tests pass (`ubel_llvm` 6 + 19, core 213, CLI 10 + 14), `run_ubel_build.sh` with the committed tables passes (68 supported programs, 56 intentional refusals, 31 of the 199 `ok_` fixtures build, 168 are refused), `run_equiv.sh` 131 passed, 0 failed at 64-bit and at -m32, and `langbench` prints the expected output in all four languages on the small inputs. Not verified: a real runner, the phone with these programs, macOS, `lsp` and the other crates that need a newer Rust than the 1.85 used here, C# beyond .NET 8 on Linux. Delivery note: the replacements applier matches a tarball member to a manifest target by file name, so a member called `README.md` overwrites the repo's root `README.md`; the benchmark doc is `LANGBENCH.md` for that reason.
- 2026-11-20 (chat 9): **M3b, `for` over a list, `contains`, printing lists, and optionals (`pop`, `first`, `last`).** As described
  under "Lists, M3b" and "Optionals": `Ty::Opt` and `Ty::Null`, `or return` / `or break` / `or continue`, `==` and `!=` on
  optionals, a field read through an optional struct, `ubel_list_snapshot` in the runtime, examples 49 to 53 (53 is the
  allocation-pressure one), `fail_opt_field`, four new refusals (`u_opt_coerce`, `u_opt_capture`, `u_opt_low`, `u_list_reverse`)
  and four older ones re-aimed at what is still refused (`u_list_for`, `u_list_pop`, `u_list_contains`, `u_list_print`, whose
  first features are supported now), and two integration tests. Checked on master `0f0167c` with Rust 1.85 and clang 18: the
  cargo tests pass (6 unit and 18 integration in `ubel_llvm`, 10 and 14 in the CLI), `run_equiv.sh` 128 passed, 0 failed at 64-bit and at -m32 (was 118), `run_ubel_build.sh` with the committed
  tables passes (67 supported programs equal `ubel run`, 54 intentional refusals, 31 of the 196 `ok_` fixtures build, 165 are
  refused), and the list and optional examples (46, 48 to 53) run clean under ASan and UBSan with the collector forced on every
  allocation. 25 hand mutants of the M3b code and the snapshot function: 22 caught; the survivors are a no-op control, `pop` not
  clearing the vacated slot (the collector keeps the object a little longer; no output shows it) and a box size of 1 byte
  (equivalent here: the collector rounds every request up to 16 bytes and a box is at most 8). The first round found a test
  hole (no example took the `or continue` path), fixed in example 52 and then caught. Mutants were run at -O0 only. Not
  verified: a real runner, Termux or a phone with lists and optionals, a Rust other than 1.85, optionals in arenas (refused),
  `-O2` under the mutants. Findings: see "Findings about the front end".
- 2026-11-17 (chat 8): **M3a, lists, and the self-hosted tokenizer compiles.** `List<T>` on the GC heap with `List.new()`,
  `push`, `len`, `is_empty`, indexing with the interpreter's negative-index and bounds rules, and element writes, as described
  under "Lists"; `ubel_list_new`, `ubel_list_grow` and `ubel_trap_index` in the runtime; `Ty::List` with a table of element
  types; the expected-type plumbing for `List.new()`; examples 44 to 48, `fail_list_index`, `fail_list_index_neg`,
  `fail_list_set`, nine `u_list_*` refusals, and two integration tests. Three older refusal examples changed their expected
  text (`u_array`, `u_enum_eq`, `u_string_list`), because lists are accepted now and they hit the next refusal. Verified on a
  fresh clone of master with Rust 1.85 and clang 18: `run_equiv.sh` 118 passed, 0 failed at 64-bit and at -m32 (was 101),
  the cargo tests pass, `ubel build` equals `ubel run` on every supported program; 20 of 21 hand mutants of the list code were
  caught (the survivor changes the growth from doubling to one more element, which is slower but not wrong); the list examples
  run clean under ASan and UBSan with the collector forced on every allocation. Coverage: 30 of 196 `ok_` fixtures compile
  (29 of 187 before; on those 187 the type refusals fell from 35 to 16, and on the 196 they are 17, but most of those fixtures now
  stop at the next feature: an untyped `List.new()` 9, a list in an arena 3, `for` over a list 2), and the self-hosted tokenizer compiles. Findings: see "Findings
  about the front end". Not verified: Termux or a phone with lists, arena lists (refused), a Rust other than 1.85.
- 2026-11-16 (chat 8): **M2b, `float` and `double`.** Types, literals, `+ - * / %`, negation, comparisons, `as` both ways,
  printing and interpolation, and `sqrt floor ceil abs min max`, as described under "Floating point". The printer is a port of
  Rust's Dragon in `runtime/ubel_float.h`; `scripts/float_diff.sh` (with `float_diff_gen.rs` and `harness/float_diff_check.c`)
  compares it with Rust's `{}`: 1,628,276 values, 0 differences (17,028,276 in a larger run, and under ASan and UBSan; Rust
  1.75 and 1.85 write the same corpus). New: examples 38 to 43, `fail_div_zero_f64`, `fail_div_zero_f32`, `fail_rem_zero_f64`,
  five `u_float_*` refusals, two integration tests (one links `%` and `floor`, so it needs `-lm`), `-lm` in the driver and the
  suite, `-msse2 -mfpmath=sse` for `-m32`, and `ubel_float.h` embedded by the driver. Verified on a fresh clone of master with
  Rust 1.85 and clang 18: `run_equiv.sh` 101 passed, 0 failed at 64-bit (was 86; the new ones go through -O0, -O2 and ASan
  and UBSan); the cargo tests pass; 19 hand mutants of the emitter caught (17 of the first 18; the survivor was `>=` mutated
  to `>`, because no example compared equal operands, so examples 38, 39 and 42 got those cases and a `<=` mutant was added).
  Effect on coverage: 29 of 187 `ok_` fixtures compile (28 before; the type refusals fell from 39 to 35), and the
  self-hosted tokenizer's first refusal moves from its `double` field to its `List<int>` parameter. Findings: see "Findings
  about the front end" and "Known differences". Not verified: Termux or any real phone, `-m32` x87 behaviour beyond the
  suite, a Rust older than 1.85 for the whole workspace.
- 2026-11-15: First real CI run of the `Ubel build` workflow (run 1, the x86_64 and aarch64 runners, master `d439222`):
  80 of 81 checks passed on both and `29_string_unicode` failed, the Unicode drift above: the committed tables were
  15.0.0 and the runner's Rust is newer. Cause on my side: the tarball I delivered (ubuildci-8) held only
  `run_ubel_build.sh`, not `regen_unicode.sh`, and the workflow did not regenerate. Reproduced locally on master with
  Rust 1.85 (1 failed, 80 passed, the same counts); `unicodeci-9` added `regen_unicode.sh` and a workflow step (81 pass,
  exit 0 on a fresh clone). The owner then chose to remove the cause: `crates/ubel_llvm/build.rs` generates the tables
  at build time (`gen_unicode.rs` split into `tables`, `header`, `example`, `main` unchanged for the scripts; the driver
  embeds the result from `OUT_DIR`). Verified on a fresh clone of master with Rust 1.85: with the committed 15.0.0
  header and example left alone and no regeneration, `ubel build` equals `ubel run` on all 81 checks; the generated
  header equals the standalone generator's; `cargo test` passes (6 + 12 for `ubel_llvm`, 10 + 14 for the CLI, one new unit
  test); `run_equiv.sh` 86 passed, 0 failed; 3 of 3 hand mutants caught (the committed header embedded again, the
  generator panicking, where the build still succeeds with a cargo warning, an empty header). Not verified: a real
  GitHub run of this, Termux, and a different Unicode version end to end (1.85 and 1.89 both have 16.0.0; 1.75 can only
  run the generator, not the workspace).
- 2026-11-13: M1b: `ubel build` in the `ubel` command line (`crates/cli/src/commands/build.rs`, `tests/build_tests.rs`), and
  `ubel_llvm` joins the main workspace (a member, not a default member; its own `[workspace]` table and its nested
  `Cargo.lock` are gone). Re-checked on master `cd9cf5d`, which has the owner's new operator checks in sema: the suite then
  failed one example, `u_neg_unsigned`, because sema now rejects negating an unsigned integer before the emitter can refuse
  it. That example is deleted and `u_for_sized` replaces it; a `for` loop over a sized-integer range used to fail with an
  internal-sounding type error and now gets a located "not supported yet". Verified on a fresh clone with Rust 1.85, because the workspace lockfile is version 4 and the
  1.75 used for the earlier work cannot read it: the CLI and the emitter build in the workspace; `cargo test` passes
  (5 + 12 for `ubel_llvm`, 10 new + 14 existing for the CLI); `cargo test --workspace --all-targets`, which is what CI
  runs, passes (44 test binaries, 1381 tests; with Rust 1.89, because the LSP crate's newest dependencies need 1.88); the
  equivalence suite gives 86 passed and 0 failed at 64-bit and at `-m32` (with Rust 1.85 it first regenerated the
  Unicode tables, 15.0.0 to 16.0.0, and then passed); a release build of the CLI with the workspace's LTO profile works
  and `ubel build` of the target program matches `ubel run`; all 15 hand-made mutants of the new command were caught.
  `cargo test --workspace` in CI now runs the `ubel_llvm` tests too (they skip when no clang 15 or newer is installed). **Found:** the committed `Cargo.lock` is
  from the initial commit and lists only `ubel_stratum`, so cargo rewrites most of it on any build and CI does not use
  `--locked`; it was left alone. Not done: a CI step that runs `ubel build` on a runner, float and double (M2b).
- 2026-11-10: M2a: `assert` and `panic`, and the fixed-width integers `i8 i16 i32 u8 u16 u32 u64` ("Integers and `assert`"
  above): literals, every operator, casts, printing, struct fields, enum payloads, closures. New: examples 33 to 36, five
  `fail_` examples and two refusal examples, a regenerated `u_sized_int` (now a refusal for `short`), `ubel_print_u64`,
  `ubel_u64_len`, `ubel_u64_write` and `ubel_panic` in the runtime. Also fixed: shifts are masked and `MIN / -1` is
  defined (both were undefined for `int`). Of the `ok_` fixtures 28 of 176 now compile (they were 4 of 168), and `assert`
  is no longer a first refusal for any of them. **Found:** plain `int` arithmetic in the interpreter goes through `f64`
  (precision lost past 2^53, saturation instead of wrapping; "Known differences"), a core bug for you. Verified on a
  fresh clone: the suite gives 86 passed and 0 failed at 64-bit and at `-m32`; 27 of 28 hand-made mutants were caught
  (the other is an equivalent: LLVM reads `i8 200` and `i8 -56` alike; two real test gaps were found and closed along
  the way); the examples also match the interpreter under clang 15, 18, 19 and 20 and on emulated 32-bit ARM and aarch64 Linux (43 programs each; see `ANDROID_TERMUX.md`). Also: `Str` is accepted as
  another spelling of `string` (example 37), which moves the self-hosted tokenizer's first refusal to its `double`
  field. Not done: floating point (M2b), collections.
- 2026-11-10: M1a: `ubel-llvm build prog.ubl -o prog` (new module `driver`; "Building an executable" above). One
  command from source to a native executable: the IR, the embedded C runtime and one clang invocation. Tests: 5 unit
  tests (the compiler search, with fake compilers) and 12 integration tests (examples against the interpreter, the
  failure paths, temporary directory hygiene, the command line). 17 of 17 hand-made mutants of the driver and the
  command line were caught (one of them, the dropped `-Wno-override-module`, only by the assertion on the command string, because that flag changes no output). Not done: `ubel build` in the `ubel` CLI and the workspace join (M1b), a runtime cache,
  Windows and macOS.
- 2026-11-10: The folder `crates/llvm_poc` is renamed `crates/ubel_llvm` (the owner's choice; section 7 of
  `LLVM_BACKEND_STATUS.md`). One delivery: the directory rename and the path rewritten in 24 files; the two workflows
  were changed separately, by hand. Nothing else changed. Checked on a fresh clone of master 9a46e6c (it already has the
  owner's pipe and array-hint work in core): the emitter builds, `run_equiv.sh` gives 72 passed and 0 failed at 64-bit
  and at `-m32`, the GC test runs 17 tests in each mode, 176 `ok_` fixtures pass sema and 181 `err_` fixtures fail it,
  and the regenerated Unicode files are byte-identical to the committed ones.
- 2026-11-08: A9c follow-up: the string-building methods allocate in the receiver's arena (owner's decision).
  The helpers take an arena parameter; the emitter maps the sema `ArenaId` in a receiver's `&arena` type to the
  open arena pointer. `examples/32_string_arena` (a receiver from an outer arena used in an inner block, 20,000
  iterations in one arena) is identical to the interpreter at -O0, -O2 and under ASan+UBSan at 64-bit and 32-bit
  and under `UBEL_GC_STRESS=1`, with zero GC allocations in the whole program; example 30 now makes 10 fewer GC
  allocations than before (620,314 against 620,324) because its arena function allocates in the arena. Five
  mutants (the innermost arena instead of the receiver's, always a GC copy, the mapping never recorded, the C
  helper ignoring its arena, no 16-byte rounding) are all caught: the first by the nested example, the next two by
  the IR directives, the last two by `rt_gc_test str_build_arena`; the example alone cannot see where a string
  lives, which is why the harness test exists. New: `// expect-ir:` and `// expect-no-ir:` directives in
  `run_equiv.sh`. Not tested: a closure body (the arena filter exists for it; closures that take arena strings are
  refused elsewhere), and a borrowed `&arena string` parameter as receiver (falls back to a GC copy by
  construction, not by a test).
- 2026-11-08: E1 (from `docs/GOOSE_STUDY.md` F2, roadmap D4), payload-free enum variants as static objects,
  provisional. `enum_ctor` returns a private constant `@.enumv.Enum.Variant` (tag, zeroed slots, emitted after
  the enum types) instead of allocating, for every variant without a payload, in unit-only and in mixed enums.
  `examples/31_enum_unit`: payload-free variants in HIGH, `@tier(low)`, `@tier(mid)` outside an arena, inside
  `with arena`, in a struct, a closure and a million-step loop, mixed with payload variants. Identical to
  the interpreter at -O0, -O2 and under ASan+UBSan at 64-bit and 32-bit. Four mutants (tag always 0 in both
  initializer shapes, variant index off by one, allocation restored) are caught; the mixed-enum one first
  survived because `Shape.Dot` is variant 0, and `Token`, whose payload-free variants are 1 and 2, fixed that. Not done: the plain-integer
  form for unit-only enums (a value is still a pointer, to a static object), and the roadmap D4 row still
  says "keep the uniform object". Found: sema rejects an arena-scoped enum value flowing into a struct field
  (`Lamp { on = Light.Green, .. }` inside `with arena` gives "`&arena Light` ... cannot outlive it"), which is
  D6, not E1. Not run: CI on real runners, Termux, macOS.
- 2026-11-07: A9c, the string methods that build a string, provisional. `to_upper`, `to_lower`, `trim`,
  `trim_start`, `trim_end` and `replace` with Rust's full Unicode semantics, through tables generated from the
  standard library (`scripts/gen_unicode.rs`, `runtime/ubel_unicode.h`, Unicode 15.0.0), each result a new GC
  string (rule S4: my choice, not confirmed); refused in LOW and in MID outside an arena. `examples/29_string_unicode`
  (generated) and `examples/30_string_build`; refusal examples `u_string_value` (repurposed: LOW),
  `u_string_build_mid`, `u_string_replace_arg`. Both examples identical to the interpreter at -O0, -O2 and
  under ASan+UBSan at 64-bit and 32-bit, and under `UBEL_GC_STRESS=1` (620,324 and 8,520 collections, one per
  allocation). 26 mutants of the helpers (sigma always medial or always final, no skipping before or after the
  sigma, a lost context side, ASCII and table off-by-ones, a binary search that is off by one or excludes either
  range edge, a pool offset and an expansion length that are wrong, trimming one character only, overlapping
  `replace` counts, a lost end match for the empty needle, a wrong 3-byte mask, a wrong lead byte, a wrong
  length) are caught; one of them (no skipping before the sigma) only by the generated example, so the
  hand-written one now has that case. Found: while the first probe of `Cased` said U+02B0 was not cased, the
  rule skips ignorable characters before looking for a cased one, so the generator now measures what the rule
  can find. Found, in core and not changed: the lexer has no `\u{...}` escape (any character can be written in
  a literal as itself), and a call whose first argument is a parenthesised expression followed by a method
  call fails to parse (`println((a + "y").len())` gives "unexpected `)`", while `println(1, (a + "y").len())`
  and `let n = (a + "y").len()` are fine). Not run: CI on real runners, Termux, macOS; the tables against a
  Rust newer than 1.75 (the regeneration path was tested by faking the version only).
- 2026-11-07: A9b, `match` on a string, provisional. String literal arms, `|` of literals, `_` and a name that
  binds, as a chain of `ubel_str_eq` tests in arm order (first match wins, scrutinee evaluated once), in every
  tier. `examples/28_string_match`; refusal examples `u_enum_string` (repurposed: `match` on an integer, the
  name is historical; it used to test `match` on a string, see 2026-10-31), `u_match_string_guard`,
  `u_match_string_value`. 66 of 66 locally at 64-bit and 32-bit; example 28 under `UBEL_GC_STRESS=1` identical
  at both widths and at -O0 and -O2 (200,229 collections, one per allocation); fixtures unchanged (165 ok, 169
  err). Eight mutants of the lowering (only the first alternative of `|` tested, last arm wins, catch-all
  routed to the end, binding not stored, every literal sent to the first arm, test polarity inverted, a trap
  where nothing matches, the value-form refusal removed) are all caught. Found: when no arm matches the
  interpreter does not fail, it gives a unit value and carries on, and sema does not ask for a catch-all on a
  string `match`; the emitter refuses a value-form `match` without one and lets a statement fall through.
  Found: sema rejects a `match` on an arena string (the literal patterns are typed `&arena string`); not
  changed, see `docs/ARENA_STRINGS.md`. Not run: CI on real runners, Termux, macOS.
- 2026-11-06: A9, the string methods that read a string, provisional. `len`, `is_empty`, `contains`,
  `starts_with` and `ends_with`, in every tier and on arena strings; bytes, like the interpreter (checked:
  `"日本".len()` is 6 in both). `examples/27_string_methods`, `rt_gc_test str_helpers` (16 tests), refusal
  examples `u_string_value` (repurposed to `to_upper`), `u_string_list`, `u_string_method_arg`. 63 of 63
  locally at 64-bit and 32-bit; example 27 under `UBEL_GC_STRESS=1` is identical at both widths (400,212
  collections, one per allocation); fixtures unchanged (165 ok, 169 err). Mutants of the three helpers (first
  byte only, no restart after a partial match, wrong offsets, empty needle, dropped length checks) and of the
  emitted IR (operands swapped at all 62 call sites, results inverted, `is_empty` inverted) are caught; the
  dropped length check in `contains` survives because the loop bound already covers it. The first version of
  the example missed a dropped length check in `starts_with` (the bytes behind the string did not match), which
  is why the harness test has the layout case. Found: the interpreter has no `find` and no `substring`, and
  its `contains` family answers `false` for a non-string argument. Not run: CI on real runners, Termux, macOS.
- 2026-11-04: GC hardening, step 3: global roots, provisional. `ubel_gc_add_root(addr, bytes)` and
  `ubel_gc_remove_root(addr)`: the registered memory is scanned word by word at every collection, like the stack;
  regions are keyed by start address (adding the same start changes the length); a NULL address, under one word,
  or removing an unregistered address aborts. New test `rt_gc_test global_roots` (15 tests): both ends of a region
  (the word one past the end is not scanned, the word before the start is not), a changed length, a start that is
  not word-aligned (only the words that fit inside), nothing registered (the global keeps nothing alive), and 300
  one-word regions removed in an order that exercises the swap-with-last removal; `misuse` has 3 more cases.
  Mutants caught at -O0 and -O2, 64-bit and 32-bit: the last word skipped, removal one past the end, the scan not
  called, a same-start add appended instead of changing the length, an unaligned start. The emitter registers
  nothing, because it defines no mutable globals (checked: its only globals are `private unnamed_addr constant`).
  `run_equiv.sh` at 64-bit and `-m32`: 59 passed, 1 failed each (`20_arena_strings`, waiting for the D3b sema patch).
  Not run: Termux, macOS, CI on real runners.
- 2026-11-04: GC hardening, step 2: collect-on-every-allocation mode, provisional. `UBEL_GC_STRESS=N`,
  `ubel_gc_set_stress`, `GC_STRESS=N` for `run_equiv.sh`. New test `rt_gc_test stress_mode` (14 tests): in stress
  mode it builds objects reachable from one kind of place only (struct fields, a pointer array, an array on the
  large-object path, a scannable arena with retired chunks, enum-like and closure-like objects) while each new
  object is held only by the builder's frame, checks a collection happened before every allocation, that every
  object is intact, and that live bytes equal the bytes allocated (nothing in it is garbage); then churns, then
  drops everything and expects 0. Mutants: a trigger that never collects is caught; skipping the arena roots is
  caught (crash); a scan that starts above the collector's own frames is NOT caught by this test (the
  `register_root` test catches it). Whole example suite under `GC_STRESS=1`: 64-bit 59 passed and 1 failed, `-m32`
  59 passed and 1 failed, each time with `20_arena_strings` (waits for the D3b sema patch) the failure; every
  other example is identical to the interpreter at -O0, -O2 and ASan+UBSan with a collection before each of
  its allocations (for example 610,225 collections in `24_string_ops`, 1,800,331 in `25_arena_scan`). It found no
  collector bug in the examples. Not run: Termux, macOS, CI on real runners; `-m32` without stress after the
  script change.
- 2026-11-04: GC hardening, step 1, provisional. 32-bit `rt_gc_test` flake traced and fixed (see Bugs found):
  `setjmp` buffer and clock readings no longer scanned as roots, plus two new tests, `register_root` and
  `clock_alias` (13 tests). After the fix at 32-bit -O0: `large_basic` 0 of 3000 runs failed (about 0.9% before),
  `array_ptr` and `array_large_children` 0 of 1500 each, `classes` and `reuse` 0 of 800, `interior` 0 of 400.
  `run_equiv.sh` at 64-bit and `-m32`: 59 passed, 1 failed each time, the failure being `20_arena_strings`,
  which waits for the D3b sema patch. Not run: Termux, macOS, CI on real runners.
- 2026-11-02: D2 closed, provisional. Sema `TIER-017`: a LOW function may call a closure only if it is an
  immutable local bound straight to a lambda in that function; the emitter applies the same rule, so a LOW
  function can now create and call closures (`26_closure_low`). `u_closure_low` now tests a capturing
  closure in LOW. No other fixture or example changed behaviour (370 files checked).
- 2026-11-01: scannable arenas, provisional. An arena whose objects have pointer fields is created
  scannable, so strings, structs, enums and closures can be stored and captured in arena objects; the
  runtime scans only written bytes. Lifted: the string-field and the int/bool-only capture refusals.
  `25_arena_scan`, `rt_gc_test arena_scan`; the refusal examples `u_enum_string` and
  `u_closure_capture_string` now test `match` on a string and comparing closures (names are historical).
- 2026-10-31: A6b (string `+` and ordering), provisional. `a + b` is a GC copy wherever it is written, `<`
  `<=` `>` `>=` compare bytes. `examples/24_string_ops` (empty strings, prefixes, non-ASCII bytes, `+=`,
  a 100,000-byte string through the large-object path, strings kept alive only by a struct field and
  an enum payload across 200,000 rounds); `examples/20_arena_strings` needs the D3b sema patch, re-issued
  because the closure patch was committed over it before it ran. 57 of 57 without the patch; mutants of
  the comparison sign, the prefix tie-break, the copy offset and the LOW gate are caught.
- 2026-10-31: A7b (closures that capture), provisional, with decisions D2 (a closure's tier is that of the
  function it is created in) and D5 (the object lives in the arena of its block). Ints and bools only,
  copied at creation. Found and fixed in sema: arena closures could not be called, and the error
  panicked the checker. 55 of 55 locally; mutants of the capture code are caught.
- 2026-10-31: A7 (closures that capture nothing) and A8 (the target program compiles), provisional.
  `fn(...)` types and `fn(v: int) ...` values, static closure objects, indirect calls. The target
  program's native output is identical to `ast_builder.expected`, and it now runs in the equivalence
  loop. 49 of 49 locally at 64-bit and 32-bit; three mutants of the closure lowering are caught.
  Open: capturing closures (D5) and the tier of a closure (D2).
- 2026-10-31: A6 (strings as values), provisional. `string` as a type, static literals, `$"..."` that
  builds a string by site, `==` and `!=`, printing a string value. 44 of 44 locally at 64-bit and
  32-bit; mutants of the pointer mask and of two runtime helpers are caught. The target program
  now stops at its closure parameter (A7). Strings built in an arena were tested with the D3b sema
  patch applied (45 of 45) and are refused without it.
- 2026-10-25: Stage 1B slice 4: enums with tuple payloads and `match` (uniform heap object per
  value, per-variant pointer masks, `switch` on the tag), 36 of 36 locally at 64-bit and 32-bit,
  not yet on CI. CI summaries moved into scripts and expanded (run info, feature table,
  per-program metrics, collector activity, refusals, target status). New `docs/LLVM_ROADMAP.md`
  with the draft cross-tier matrix. Probing for it found that closures bypass the tier call
  lattice, and that no arena value can cross a call.
- 2026-10-24: Stage 1B slice 3: edge structs and struct references (`&x`, `&L T` fields,
  `[lifetime L]` on functions), 27 of 27 locally at 64-bit and 32-bit, not yet on CI. CI
  confirmed slices 1 and 2 (run #2: 21 of 21; run #3: 22 of 22, both runners). Benchmark
  run #5 recorded: aarch64 identical to run #4, x86 LOW moved more than HIGH or MID,
  unexplained. The target program's first refusal is now `enum`.
- 2026-10-23: Stage 1B slice 2: plain structs (GC allocation in HIGH, arena bump allocation
  inside `with arena`; MID-outside-arena and LOW literals refused). 21 of 21 locally at
  64-bit and 32-bit, not yet on CI. Fixed a parameter-name collision in the emitter and made
  the runtime's stack scan ASan-exempt. Wasm demo now skips allocating programs. Front-end
  findings recorded. `examples/arena_demo/ast_builder.ubl` (a sketch that did not parse)
  rewritten as a runnable program and made the emitter's target; roadmap to it recorded.
- 2026-10-22: Stage 1B verified on CI (15 of 15 on x86_64 and aarch64, cargo 1.99.0).
  Benchmark run #4 recorded; three x86 runs show the runner pool is not uniform, so the
  report now prints the host CPU model. Browser-playground feasibility checked: emitted IR
  runs in a wasm engine (10 of 10 identical to the interpreter), in-browser LLVM exists but
  is large, HIGH-tier GC on wasm needs precise roots. `run_wasm_demo.sh` added.
- 2026-10-21 (later): Stage 1A run #3 recorded. Stage 1B first slice added: `ubel_llvm`
  emitter crate, 15 example programs, `run_equiv.sh`; matches the interpreter locally at
  -O0, -O2 and under ASan + UBSan, 64-bit and 32-bit. Arena cleanup on every exit path
  verified by deliberately breaking it. Provisional framing and validation plan added.
- 2026-10-21: Stage 1A added (`bench/boundaries.ll`): arena lifecycle sweep, callback and
  copy-out across MID/HIGH, iterator pattern with the hidden-root hazard and scannable
  arenas, calls into LOW. Self-tested.
- 2026-10-20: Stage 0 delivered; self-test and benchmark run on x86_64 and aarch64
  runners (run #1, above).
