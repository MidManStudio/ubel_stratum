# Ubel Stratum: roadmap for the LLVM proof of concept

Status: **provisional**. Written 2026-10-25 as the plan that sits on top of `docs/LLVM_POC.md`
(what has been built and measured) and `docs/GC_RESEARCH.md` (checked notes on collectors).
Every statement tagged *probed* was checked by running the front end on a small program in the
session that wrote this; *reasoned* means it follows from what was measured but was not tested;
*decision* means the language owner has to choose.

The plan has two tracks. **Track A** is engineering that is mostly decided: grow the emitter,
one small slice at a time, until it compiles `examples/arena_demo/ast_builder.ubl` and the output
matches the interpreter. **Track B** is a design phase: five pieces that need decisions before
more machinery is built on top of them, because the emitter slices that remain all allocate more
kinds of object and every one of them leans on the answers.

## Where things stand

**See `docs/LLVM_BACKEND_STATUS.md`, which is kept current**: what exists, what the backend does not compile yet
(measured), how far it is from a real executable, and the milestones. In short, as of 2026-11-09: slices 1 to 4
and A5 to A9 are done (strings, closures, enums and `match`, Unicode string methods, the target program
`ast_builder.ubl`); the next blockers are collections, the numeric tower, generics and a `ubel build` command.

Slices 1 to 4, as first written (kept as history):

| Slice | What it adds | Evidence |
|---|---|---|
| 1 | scalars, control flow, tier calls, `with arena` with cleanup on every exit | CI, both architectures |
| 2 | plain structs, GC allocation in HIGH, arena allocation inside `with arena` | CI, both architectures |
| 3 | edge structs, `&x`, `&L T` fields, lifetime parameters | applied to master, CI run not reported yet |
| 4 | enums with tuple payloads, `match` (statement and expression) | local only: 36 of 36 at 64-bit and 32-bit |

(The sentence that followed this table when it was written, "the next blocker is strings, and behind strings
closures", is out of date: both landed and the target program compiles.)

---

## Track A: emitter slices to the target program

Each slice ships with examples that must match the interpreter at -O0, -O2 and under ASan+UBSan,
a refusal test for what is still out, and a deliberately broken emitter that proves the new test
can fail.

| # | Slice | Needs first | Notes |
|---|---|---|---|
| A5 | GC large objects | nothing | **Done in the runtime, provisional** (`docs/GC_LARGE_OBJECTS.md`): size classes to 32 KiB, large objects as runs of spans, pointer-free objects of any size (`ubel_gc_alloc_noscan`), pointer-holding arrays of any size (`ubel_gc_alloc_array`). Tested in C at -O0, -O2 and under ASan+UBSan, 64- and 32-bit, with mutation checks. The emitter does not use it until A6. |
| A6 | Strings as values | A5, decision D3 | `Var(string)`, `show`, `apply`, `==` on strings, printing a string value, interpolation that builds one. Where interpolation allocates follows the same site rules as a struct literal. |
| A7 | Closures | decision D5 | Non-capturing first (code pointer plus a uniform closure object), then capturing ones. Completes `build_and_eval` and `compile_expression`. Sema already accepts closure calls from every tier (see B4), so the tier of a function type has to be settled before this is emitted. |
| A8 | Target program compiles | A5, A6, A7 | The emitter output must equal `ast_builder.expected`; the program moves from the guard in `run_equiv.sh` into the equivalence suite. |
| A9 | Beyond the target | A8 | Collections in each tier, generics (monomorphization), traits (the traits chat), sized integers and floats, `for` over collections, `Unique`/`Pool`/`Handle`. Each is its own design question; none is needed for the target. |
| A10 | Evidence | A8 | Cross-language baselines (C, Rust, Go, C#) with matching object sizes and warm-up, a small real program in Ubel, a Mid Engine style workload, and the benchmark methodology items (warm-up, dispersion, raw samples, hardware counters). |

Parallel to A5 to A8, and not blocking them: run the slice 3 and 4 CI workflows on both
architectures, and the GC hardening list in B1.

---

## Track B: the design phase

Suggested order: **B4 first**, because it is the specification the others must satisfy, with
**B5 started alongside it**, because the matrix is the statement of the invariants a proof
needs. Then B2 and B3, then B1, whose design depends on what the other four allow.

### B4. The cross-tier communication matrix

This is a first draft, filled from what the front end does today (*probed*), with gaps marked.

**Who may call whom** (every pair was checked; "yes" means sema accepts it).

| caller \ callee | HIGH | MID | LOW |
|---|---|---|---|
| HIGH | yes | yes | yes |
| MID | **no** | yes | yes |
| LOW | **no** | **no** | yes |

A tier may call itself and the tiers below it. The rule is clean and is the base of everything
else.

**What may cross a call** (*probed* unless marked).

| Value | Down a call (HIGH to MID or LOW, MID to LOW) | Into a closure called from MID | Back up (returned) |
|---|---|---|---|
| int, bool | yes | yes | yes |
| GC struct or enum (same pointer, aliased) | yes (HIGH to MID and HIGH to LOW) | yes | yes, when it came in as a parameter |
| arena value (struct, enum, `&L` reference) | **rejected by sema**, including to a `&L` parameter of a named function | **rejected** | **rejected** (`&arena T` cannot outlive its block) |
| closure | HIGH to MID yes; capturing an int or a GC value yes | n/a | not probed |
| struct built in LOW | accepted by sema when returned to HIGH | n/a | n/a |

Three things in that table need a decision.

1. **No arena value can cross any call today.** The Stage 1A benchmark's callback pattern
   (MID builds a tree in an arena and hands a pointer into it to a HIGH closure) and the
   ast_builder sketch's `parse_expr_tree` both assume it can. In the language as written the only
   things that cross are ints, strings and GC values, so arena data is built and read inside one
   function. Either the language grows a borrowed-arena-reference parameter that sema accepts
   (with its lifetime rules), or the callback pattern is dropped in favour of copy-out, which
   measured 1.2x to 1.3x slower than building in the GC heap directly.
2. **Closures are an unchecked channel across tiers.** A `@tier(low)` function can call a
   function-typed parameter, and sema accepts a closure that allocates GC structs being passed
   into it (*probed*, including the allocating case). That breaks the premise that makes LOW cheap
   and safe in the PoC: "LOW code allocates nothing and calls nothing in another tier, so no
   collection can start while it runs" (Stage 1A measured a LOW boundary of 0 to 0.4 ns on that
   basis). The call lattice above checks named calls only. A function type needs a tier, and
   calling a closure from tier T needs closure tier at most T.
3. **Where a MID helper outside `with arena` allocates** is undefined (open decision 3 in
   `MEMORY_MODEL.md`). Because arena values cannot cross calls, the answer may fall out of
   decision 1: a MID helper could simply not be able to build values for its caller. Chat 10 found that this does not fall out of D1: the arena binary-trees benchmark needs a MID function (`make`) to return a tree built in its caller's arena, which D1 as built (borrowed parameters only) does not cover. The allocator questions are now D9 to D11.

*Deliverable:* a table like the two above that is complete (every value kind against every
boundary, including closures, returns, captures, stores into fields and collections), each cell
marked allowed, forbidden or copied, with the reason, and one test in `tests/fixtures` per cell.

### B2. Arenas and allocation types

What exists: `with arena(size) { }` with size treated as a chunk size, plain and scannable
arenas in the runtime, edge structs with lifetimes, and per-site allocation decided by where a
literal is written (inside `with arena`: the innermost arena; in HIGH: the GC heap). The grammar
also has `with gc`, `with heap` and `with pool` blocks, which the emitter refuses and nothing here
specifies.

What the probes found: a plain struct cannot hold an arena struct (reported as escaping, even from
the same arena), an `edge struct` with `&L` fields can; enums cannot take a lifetime and cannot hold
arena references; `&L T?` accepts neither `null` nor any "none" spelling; so a **recursive arena
tree cannot be written today**, and the ast_builder rewrite uses fixed-shape node graphs. That is
a language gap, not an emitter one.

To settle:

1. Whether an arena's size is a chunk size (today) or a hard limit, and what happens on exhaustion.
2. How an arena that holds pointers into the GC heap is declared: the Stage 1A hazard (a plain
   arena holding the only reference to a GC object loses it to the collector) is reproduced on CI.
   Options measured so far: scannable arenas (18% to 28% faster than a GC-owned list on that
   workload), arena kind chosen by the compiler from the stored types, root registration, handles,
   or forbidding the store.
3. How a recursive arena structure is expressed: optional arena references, arena-capable enums,
   or arena-resident lists.
4. The allocation-site rule as a table: tier, lexical context and type against allocator, with
   `with gc`, `with heap` and `with pool` either specified or removed from the grammar.

*Deliverable:* the allocation-site table, the arena size and exhaustion rules, one chosen answer
for the hidden-root hazard, and the language change (or refusal) for recursive arena structures.

### B3. The LOW tier

What exists: LOW functions are accepted by sema and can read GC data passed in (arena values
cannot be passed to them, see B4); LOW struct literals are built (D32, slice S1: a slot in the function's stack frame; the design is docs/LOW_DESIGN.md);
`Unique.new(...)` passes sema and the interpreter reads and writes fields through it (checked in chat 16; the earlier
note that it panics is stale), and the emitter lowers it in LOW (D32 S3b2); `*p`, `deref p`, `p.get()`, `p.take()` and `p.set(v)` on a `Unique` are typed by sema and run by the interpreter (D32 S3b1, chat 18);
move checking in sema covers `Unique` locals, by-value parameters and call results (D32 S3a, by inferred type) and, since S4a, struct fields as partial moves. Measured (provisional): a LOW call boundary costs 0 to 0.4 ns; LOW malloc/free ran from
about parity to 1.7x slower than the GC heap when little data stays live, and 1.4x to 2.4x faster
than it with a 6.4 MB live set.

To settle:

1. How LOW allocates and frees (`Unique`, malloc/free, stack values, or an explicit allocator),
   and whether a LOW struct is a value or a reference (the interpreter treats every struct as a
   reference).
2. What a LOW function may hold while a collection could run. This depends on B4 item 2: it is
   only safe to hand LOW raw pointers into the GC heap if nothing it can call allocates there.
3. Whether GC objects can be pinned for LOW, and whether the collector may ever move objects
   (which would forbid raw pointers outright).
4. The interpreter has to run `Unique` so there is something to compare LOW code against.

*Deliverable:* LOW's allocation and ownership rules, the pinning rule, and `Unique` working in
the interpreter, so slice 5 of the emitter (LOW) has an oracle.

### B1. A proper garbage collector

What exists, and is measured (two shared CI runners, hand-written IR, provisional): a
stop-the-world, non-moving mark-sweep collector with size-class spans, a conservative stack scan
and precise heap masks per object. Marking costs 10 to 15 ns per live node, a 6.4 MB live set
spent 52% to 59% of the run in collection with 2.2 to 3.1 ms pauses, and allocation costs 7 to
14 ns against 1.5 to 5 ns for an arena bump. Limits: a global is a root only if its memory is registered (`ubel_gc_add_root`), one thread.

Hardening that does not need a design decision, and gates everything after it:

1. DONE (2026-11-04, provisional): global roots (`ubel_gc_add_root`) and a collect-on-every-allocation mode (`UBEL_GC_STRESS=N`, `GC_STRESS=N` for `run_equiv.sh`), run over the whole example suite at 64-bit and 32-bit; a 32-bit false-retention bug was also fixed (docs/LLVM_POC.md, Bugs found)
   (large objects, A5, are in the runtime).
2. Stress tests that put objects in every place a pointer can live (struct and enum payloads,
   closures when they exist, scannable arenas) and check survival and reclamation.

To settle, in this order:

1. **Roots.** The stack scan is conservative, which is an assumption about the C compiler and
   stack layout, not something the language can promise, and it cannot work on wasm (no stack
   to scan). A precise alternative is a shadow stack or compiler-generated stack maps.
2. **Moving or not.** Compaction and generations need a moving collector, which conflicts with raw
   pointers handed to LOW (B3).
3. **Generations.** An arena already behaves like a nursery that dies wholesale; whether HIGH needs
   its own is a measurement question (the notes in `GC_RESEARCH.md` say what barriers cost).
4. **Concurrency and pauses.** Only after the above, and only if a workload needs it.

*Deliverable:* a collector design note with the choices above made and justified by measurements
from the example suite, and the hardening list green on both architectures.

### B5. The proof

What can be proved, and what cannot, stated plainly. A proof is about a **model**, not about the C
runtime or about LLVM. The practical shape is a small core calculus of Ubel (functions, structs,
enums, closures, three tiers, arena blocks, a GC heap, owned LOW values) with a small-step
semantics, and theorems about it:

1. **Type safety:** progress and preservation for the tiered calculus.
2. **Region safety:** no dereference of an arena object after its block has ended (the outlives
   relation is the invariant).
3. **Collector safety:** every object reachable from the roots is retained, with the roots
   defined by the model (this is where the hidden-root hazard shows up as a missing premise:
   a plain arena must either be scanned or forbidden to hold the only reference).
4. **Boundary lemmas:** one per cell of the matrix in B4. "No GC allocation while LOW runs" is
   one of them, and the closure finding above is a counterexample to it in today's sema.
5. **Ownership safety for LOW:** no use after free, no double free (linear moves).
6. **Compilation correctness** for the emitted subset: the IR simulates the model. Differential
   testing against the interpreter, which is what the equivalence suite does, is evidence for
   this, not proof.

Approach and prior art: this is the shape of the region-calculus line of work (Tofte and Talpin's
region inference, Cyclone) and of the Rust-semantics line (RustBelt); those are the references to
read first for structure. Mechanizing it in a proof assistant (Lean, Coq or Isabelle: a choice for
the owner) is optional and can come after the paper proofs.

Steps: (a) write the invariants as the B4 matrix; (b) write the semantics for the fragment
arena + outlives and prove 2; (c) add the GC heap and prove 3; (d) add closures and tiers and prove
type safety; (e) check each theorem against the implementation: sema must reject exactly what the
calculus rejects, so any difference is a bug in sema or in the model, which is the most useful output
of the exercise; (f) property-test the C runtime against a reference model of the collector.

What the PoC contributes: executable evidence, a place to find counterexamples (two so far: the
hidden-root hazard, and closures bypassing the tier lattice), and the matrix as the statement to
prove. What it cannot give: proof of the conservative scan, which rests on compiler and stack
behaviour, or of the C runtime without a separate verification effort.

*Deliverable:* the core calculus written down, the proofs for 2 and 3 on paper, and a list of every
place sema and the calculus disagree.

---

## Decisions needed from the language owner

| # | Decision | Blocks | Default I would take if told to proceed (provisional) |
|---|---|---|---|
| D1 | Can an arena value cross a call (a borrowed-reference parameter), or is copy-out the only way? | B4, B2, A7 | Allow a borrowed `&L` parameter with a lifetime tied to the caller's arena, because the callback pattern is the design's main selling point and copy-out costs 1.2x to 1.3x. |
| D2 | Does a function type carry a tier, and is calling a closure checked against it? | B4, B3, A7 | DECIDED by the owner (2026-10-31): a closure's tier is the tier of the function it is created in. A function type carries no tier, so only LOW can be checked: a LOW function may call only a closure it created itself (TIER-017); MID and HIGH may call any. In sema and in the emitter, provisional. |
| D3 | String representation: GC object `{length, bytes}`, literals static, interpolation allocates by site. DECIDED as D3b (chat 4): sema tracks arena strings, a run-time `+` always allocates in the GC heap, see docs/ARENA_STRINGS.md | A6 | Both halves are in: the emitter half (A6, A6b) and the sema half (docs/ARENA_STRINGS.md). |
| D4 | Enum payload-free variants: uniform heap object (today) or plain integer | A4 | Keep the uniform object for now, revisit once strings and closures exist. |
| D5 | Capturing closures: closure object holds captured values, in the GC heap or the arena by site | A7 | DECIDED by the owner (2026-10-31): a capturing closure's object lives in the arena of its block and dies with it. My reading, not confirmed: in a HIGH function outside any arena the object is a GC object (by site, like a struct literal); MID outside an arena and LOW refuse it. Implemented (A7b), provisional. |
| D6 | Recursive arena structures: optional references, arena-capable enums, or arena lists | B2, A8 | Needs your call; the target program does not depend on it. |
| D7 | Moving collector: allowed or never | B1, B3 | Never, until a measurement shows non-moving costs too much. |
| D8 | Proof assistant, or paper proofs only | B5 | Paper first. |
| D9 | Which allocator kinds does MID build into the language? | B2 | DECIDED by the owner (2026-11-24), provisional: the lifetime-shape rule. A kind is built in only if it has a distinct lifetime shape that scope-based reclamation expresses and that neither tracing (HIGH) nor per-object free (LOW) serves: the arena (everything dies together) and the pool (same-size objects with individual lifetimes and stable handles). Combinators (tracking, fallback, size routing, a thread-safe wrapper) and any further kind are std, written in Ubel once traits exist, with the mid-alloc and mid-arena crates of mid-engine as the design to port. A general malloc and free heap is LOW's job, not MID's. Nothing implemented. |
| D10 | Where does a MID function outside its own `with arena` allocate (open decision 3 in MEMORY_MODEL.md)? | B2, M3c, the arena benchmark row | Leaning (owner, 2026-11-24), not final: a hybrid. The default is a hidden ambient-allocator parameter: a function that allocates, directly or through its callees, receives its caller's innermost open allocator; a call with none open is a compile error; sema tags the result with that region (D1 v2). An explicit named handle comes with it, for the cases where two arenas are live at once (an interner arena that outlives a per-file AST arena). Considered and not preferred so far: a run-time current-arena pointer (the error shows only when the call runs, and async tasks would need it saved per task) and explicit-only (new syntax, the longest wait). First stage BUILT in chat 10 (provisional): the hidden parameter for arenas only, resolved statically in the emitter and found by emitting to a fixed point. Hole closed in chat 10 (D1 v2, first step): sema tags the result of a call to such a function with the arena the call is written in, so an arena value crosses a call only as a borrow (`check(&t)`); optional and list results are not covered yet. It settled the refusals that said where it allocates is not decided yet for structs, enum payloads, closure objects, string `+` and methods, lists and boxed optionals (lists themselves still live in the GC heap); an interpolated string, a closure body and `main` stay refused. |
| D11 | Syntax and variants for MID allocators | B2 | Open. Candidates, placeholders and none decided: the kind in the head, with options for variants of one family, `with arena(500KB)` (grows in chunks) and `with arena(500KB, fixed)` (a hard limit); `with pool<T>(n)` stays a separate form because it is typed and frees individually; `as name` binds an explicit handle and `in name` allocates in it; later `with` over any std allocator value once traits exist. Open too: whether the scratch (reset and reuse) and fixed-limit variants are options on arena or forms of their own, and what a full fixed-limit arena does, since the language has no out-of-memory channel yet. `with gc` and `with heap` are still in the grammar and refused by the emitter (B2 item 4: specify or remove). |
| D12 | Do big arena chunks stay mapped for reuse after their arena ends? | B2, the arena benchmark row | DECIDED by the owner (2026-11-27), provisional: yes. The runtime keeps up to four chunks of 1 MiB or more and hands one to a new arena only when its size is exactly the size asked for; `UBEL_ARENA_CACHE=0` turns it off. Measured in the sandbox: the arena binary-trees benchmark went from 5.2x to 1.01x of Rust (page faults 820,635 to 12,363), and its peak memory rose from 34 to 50 MB. Not decided: a cap on retained bytes, giving kept chunks back under memory pressure, serving a request from a larger chunk, thread safety (the cache is as unsynchronised as the 64 KiB one). |
| D13 | Form of the `extern` keyword | FFI step 1 | DECIDED by the owner (2026-11-29), provisional: `extern fn` per function now (no body; `pub` and `safe` allowed before it); an `extern { }` block comes later as sugar for a list of them. Built in step 1 (syntax only). See docs/FFI_DESIGN.md. |
| D14 | Symbol naming of an extern | FFI step 3 | DECIDED (2026-11-29), provisional: the C symbol is the Ubel name; `@link_name("sym")` renames; names starting `ubel_` or `llvm.` are refused; two externs for one symbol must agree on the signature. Built in step 3a (also: a symbol must be a C identifier); `@link` is step 3b. |
| D15 | Type spellings in an extern signature | FFI step 3 | DECIDED (2026-11-29), provisional: width-explicit names (`i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`, `void`) and, **decided by the owner on 2026-12-01 (option B)**, `float` and `double` too, which mean C's (a float literal is a `double`, so `cbrt(27.0)` needs no cast with a `double` parameter); `int`, `long`, `uint`, `ulong`, `short`, `ushort`, `byte`, `ubyte` are refused with a message naming the spelling to write (PARSE-004, in the parser). Typing float literals from context stays a separate, undecided language change. Built in step 3a. |
| D16 | What `usize` and `isize` mean | FFI step 4 | DECIDED (2026-11-29), provisional: pointer-width everywhere (a language change; today `usize` is a `u64` alias). Built in step 4a as reasoned: sema and the interpreter keep modelling 64 bits, only a 32-bit native build narrows it, and the emitter refuses a literal above `u32::MAX` there (`isize`: above 2147483648). One sema edit was needed: a literal in an `isize` context is now recorded like `usize`, because the native `isize` is no longer the default int. |
| D17 | How the emitter learns the pointer width | FFI step 4 | DECIDED (2026-11-29), provisional: the driver asks clang (same flags, `-dM -E`, `__SIZEOF_POINTER__`) and passes the width on; `ubel-llvm emit` takes `--ptr-bits` (default 64). A `.ll` is then no longer valid for both widths. Built in step 4a: `ubel-llvm emit` also takes `--long-bits` (for D25), and the driver asks with only the flags that can change the target (`-m*`, `--target=`, `-target`, `-arch`). |
| D18 | Tier of an extern fn | FFI step 1 | DECIDED (confirmed by the owner on 2026-12-01), provisional: implicitly LOW (the only tier callable from all three); another `@tier` on one is a parse error. Built in step 1. |
| D19 | Call safety of an extern | FFI step 2 | DECIDED (2026-11-29), provisional, as "whatever Rust does": a call needs an `unsafe` context unless the declaration is `safe extern fn` (spelling A, **confirmed by the owner on 2026-11-30**). Parser built in step 1; sema built in step 2 (`DefKind::Function { needs_unsafe }`, an unsafe-depth counter in `tier_check.rs`, `ExprKind::Unsafe` for the value form, TIER-018). |
| D20 | What `ubel run` does with an extern | FFI step 1 | DECIDED (2026-11-29), provisional: it refuses before running anything (`ubel check` still accepts); a host-function registry is reserved for engine step 3. Built in step 1. |
| D21 | Opaque C handles | FFI step 5 | DECIDED (2026-11-29), provisional: `extern type Name`, desugared to an empty marked struct and lowered as a pointer-width integer. Parser built in step 1; lowering built in step 5 (chat 13): docs/FFI_DESIGN.md section 17. |
| D22 | NULL for a handle | FFI step 5 | DECIDED (2026-11-29), provisional: `T?` may be NULL (the pointer itself, 0 meaning none, zero cost); a plain `T` is non-null and a NULL return traps at the boundary. Built in step 5 for a plain handle: a NULL result from an extern fn and a cast of 0 both stop the program. `T?` on a handle is refused until its niche is built. |
| D23 | Linking C libraries | FFI step 3 | DECIDED (2026-11-29), provisional: the driver moves all `--` arguments after the sources (GNU ld needs libraries after the objects that use them; verified with gcc and ld 2.42, not through `ubel build`) and turns `@link("name")` into `-l<name>`; `@link` is valid only on an extern declaration. Built in step 3b: the emitter writes `; ubel-link: name` lines at the top of the IR, the driver turns them into `-l<name>` after the sources. |
| D24 | Testing and demoing the FFI | FFI steps 3 to 6 | DECIDED (2026-11-29), provisional: Rust integration tests with a tiny C library, an `ffi_NN_name.ubl` example category in `run_equiv.sh` (runs under `-m32`, ASan, GC stress), and a manual-dispatch workflow that builds the real mid-ecs staticlib and runs a world-lifecycle demo. All three are built (steps 3 to 6); the workflow of step 6 ran twice on a runner (x86_64 and aarch64): the first run failed on colour codes in the script, fixed in step 6b, and the second passed on both. |
| D25 | C's `long` and `unsigned long` in extern signatures | FFI step 4b | DECIDED (2026-12-01), provisional: option B, target-following spellings (`c_long`, `c_ulong`), as a real target-dependent type in sema; the emitter resolves the width from the target (`--long-bits`). Measured: a C `long` is 32 bits on 32-bit targets and on 64-bit Windows; `as` narrowing wraps; a full integer type is about 60 sites in 12 files. Not built; the names and where they may be written are to be confirmed. |
| D26 | Handle values | FFI step 5 | DECIDED (2026-12-05), provisional, one question at a time: a handle lives anywhere an integer can (locals, parameters, results, struct fields, list elements); `as` works in both directions, C style; `0 as Counter` stops the program (a plain handle is never NULL); `println(h)` is refused, as Rust refuses `Display` on a pointer (write `h as usize`), but only where sema knows the type: a field read inside `with arena` and one through a `&Struct` parameter are `<unknown>` to sema and print the address as a number. A total refusal needs a distinct handle type in the emitter. Built in step 5. |
| D27 | The engine demo | FFI step 6 | DECIDED (2026-12-06), provisional, one question at a time: the demo and its script live in this repository (one tarball; the workflow checks `mid-engine` out), and the demo declares the engine's system libraries itself with `@link`, while the script checks that list against what rustc names for the engine it just built. Built in step 6: docs/FFI_DESIGN.md section 19. |
| D28 | C pointers | FFI slice 2a | DECIDED (2026-12-07), provisional, one question at a time: a C pointer is written `Ptr<T>`, a type of its own; it is made by `List<T>.as_ptr()`, a real sema builtin with methods; and any `Ptr<T>` may be NULL, raw C style (`is_null()`, `0 as Ptr<T>`), because the engine's buffer functions are called twice, a NULL buffer first to learn the count. 2a-1 (the type in sema) is built: docs/FFI_DESIGN.md section 21; 2a-2 (the emitter) is built: section 22. |
| D29 | Pointees and pointer casts | FFI slice 2a-2 | DECIDED (2026-12-09), provisional, one question at a time: a `Ptr<T>` may point to a number (every integer, `f32`, `f64`), a `bool`, another pointer (`Ptr<Ptr<u8>>`, a `char **`) or a handle (`Ptr<World>`), and any pointer type may be cast to any other pointer type, C style; a struct, an enum, a string, a list, an optional or a function type is refused as a pointee until slice 3. Built in 2a-2: docs/FFI_DESIGN.md section 22. |
| D30 | C strings, Rust's way | FFI slice 2b | DECIDED (2026-12-10), provisional, after the owner asked how Rust handles it: a `c"..."` literal first (2b-1: a static NUL-terminated `Ptr<u8>`, no allocation, any tier), an explicit `s.to_cstr()` copy after (2b-2, design questions first); a Ubel string is not made NUL-terminated. 2b-1 is built: docs/FFI_DESIGN.md section 24. |
| D31 | FFI is LOW only | FFI, before slice 2b-2 | DECIDED (owner, 2026-12-11), provisional, built in chat 15 (steps 1 to 3). An extern call and a value of type `Ptr<T>` (a `c"..."` literal, `xs.as_ptr()`, a cast to a pointer, a field or an element of pointer type) may appear only inside `@tier(low)` functions, and no other function may name `Ptr` in its signature. It is a sema rule, a TIER error seen by `ubel check` and the editor, next to the unsafe rule (TIER-018), not an emitter refusal. An `extern type` handle is a plain value in any tier. Why: a pointer that exists only in LOW cannot be in a heap field when a collection runs, because LOW allocates nothing in the GC heap and calls nothing above it. Consequence: LOW cannot make a list, a struct or a string, so a pointer field, a list of pointers and `s.to_cstr()` (2b-2) wait for the LOW design (B3). Step 1, the tests, examples and engine demo calling C through LOW functions, is built, and so is the rule itself: TIER-019 for an extern named outside LOW and TIER-020 for a pointer outside LOW, in `tier_check.rs`. docs/FFI_DESIGN.md section 25. |
| D32 | The LOW ownership model | LOW tier (B3) | DECIDED (owner, 2026-12-15, chat 16), provisional, one question at a time: (1) a struct in LOW is a stack value (the Rust model: plain structs on the stack, only `Unique<T>` on the heap); (2) a struct moves by default and copies only when declared `@copy` (rejected on a struct that holds a `Unique`); (3) a `Unique<T>` is freed automatically at scope end; (4) a `Unique<T>` block is scanned by the GC only when `T` holds a GC reference (hybrid; the owner did not take the recommended closed world); (5) `*p` / `deref p` and `p.get()`, `p.take()`, `p.set(v)` both work. Build order: S1 (struct values on the stack, emitter only, built in chat 16), then S2 (`@copy` and the move rules, shared core, ask first), S3 (S3a, the move checker finds every `Unique` by its type, built; S3b1, `*p`, `get`, `take` and `set` in sema, the move checker and the interpreter, built in chat 18; S3b2, `Unique.new`, malloc and drop in the emitter, built in chat 18), S4 to S6. The S3b forks decided in chat 18: a drop flag per owner, `take` consumes `p`, the emitter refuses the moves sema cannot see, `Unique.new` holds any pure-data struct. S4 forks decided in chat 19: partial moves as in Rust, `take()` on an optional `Unique` field leaves `null`. S4a (moves by place), S4b (drop code, natively) and S4c1 (optional `Unique` fields in `check` and `run`) are built; S4c2 (the same natively) is not. S4c forks decided in chat 20: `&n.next` is an optional reference unwrapped by `or` or `match`, a `null` node is a run-time panic, the borrow checker fix comes after S4c. docs/LOW_DESIGN.md. |
