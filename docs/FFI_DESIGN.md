# FFI and engine integration: design (provisional)

Written in chat 11 (2026-11-29). **Everything here is provisional.** Each decision was made by the owner in a
design discussion held before any code was written, one question at a time with examples and pros and cons,
unless marked "proposed". The decision rows are also in `docs/LLVM_ROADMAP.md` (D13 to D24) and the history is
in the Log of `docs/LLVM_POC.md`.

## 1. Goal and scope

Ubel calls C first. That is step 1 of the engine plan in `mid-engine/docs/mid-ecs.md`, section "The Ubel
Stratum Bridge" (which describes the bridge as a design vision, not a plan). Later: C calls Ubel, an embedded
interpreter with a public host-function API, pool handles, and a strangler migration of engine code. This
document covers calling C from natively built programs ("slice 1") and the plan for the slices after it.

Only the **syntax** of slice 1 is built (section 5, step 1). The native backend does not compile an extern
yet: `ubel build` refuses it with "not supported yet", and `ubel run` refuses it with a message.

## 2. The syntax at a glance

```
extern fn labs(x: i64) i64                  // calling it needs `unsafe { }`
safe extern fn cbrt(x: f64) f64             // vouched safe: call it freely
pub extern fn toupper(c: i32) i32
@link_name("labs")
extern fn c_labs(x: i64) i64                // the C symbol is `labs`
@link("m")
safe extern fn hypot(a: f64, b: f64) f64    // adds -lm to the link line
extern fn srand(seed: u32)                  // no result

extern type Counter                         // an opaque C handle
extern fn counter_new() Counter             // never NULL: a NULL return traps
extern fn counter_try_new(enable: bool) Counter?   // may be NULL
extern fn counter_free(c: Counter?)         // NULL is a no-op in C
```

Grammar as built in step 1:

```
extern_fn   = attrs [ "pub" ] [ "safe" ] "extern" "fn" name "(" params ")" [ result ]
extern_type = attrs [ "pub" ] "extern" "type" name
```

- `extern` is a reserved word (a keyword in the core lexer). No `.ubl` file in the repository used it.
- `safe` is a contextual word: it counts only when `extern` follows it, so it stays a valid identifier.
- Parameters are named and typed. No `self`, no defaults, no generics or lifetimes, no `async`, no body, no
  fallible result. An extern type takes nothing after its name.
- **The result must start on the line of the closing parenthesis.** The result type has no arrow and `fn(...)`
  is itself a type, so a declaration without a result would swallow the `fn` of the next item. (Found by the
  first run of the fixtures; `crates/rd_parser/tests/extern_decls.rs` pins it.)

## 3. Decisions

| # | Decision | Built in |
|---|---|---|
| D13 | `extern fn` per function now; an `extern { }` block later as sugar for a list of them | step 1 (the per-function form) |
| D14 | The C symbol is the Ubel name; `@link_name("sym")` renames; `ubel_` and `llvm.` prefixes refused; two externs for one symbol must agree on the signature | step 3a (built; `@link` is step 3b) |
| D15 | Extern signatures use width-explicit type names, plus `float` and `double` (decided 2026-12-01) | parser and emitter, step 3a |
| D16 | `usize` and `isize` become pointer-width in the native build; sema and the interpreter keep 64 bits | step 4a (built) |
| D17 | The driver asks clang for the pointer width; `ubel-llvm emit --ptr-bits` | step 4a (built) |
| D18 | An extern fn is implicitly LOW (confirmed 2026-12-01) | step 1 |
| D19 | Rust's safety rule: a call needs `unsafe` unless the declaration is `safe` | parser step 1, sema step 2 (built; spelling confirmed) |
| D20 | `ubel run` refuses an extern program before running anything | step 1 |
| D21 | Opaque handles are declared with `extern type` | parser step 1, lowering built in step 5 (chat 13, provisional) |
| D22 | `T?` may be NULL; a plain `T` traps on a NULL return | step 5 (the trap is built; `T?` on a handle is refused until its niche is built) |
| D23 | `--` arguments move after the sources; `@link("name")` becomes `-l<name>` | step 3b (built) |
| D24 | Tests and demo: Rust tests, an `ffi_` example category, a real-engine demo workflow | steps 3 to 6 |
| D25 | C's `long` and `unsigned long`: `c_long` and `c_ulong`, a distinct sema type whose width the emitter resolves per target | step 4b (decided 2026-12-01, not built) |
| D26 | Handle values (chat 13): they live anywhere an integer can, `as` works both ways, `0 as Counter` stops the program, and `println(h)` is refused (write `h as usize`) wherever sema knows the type | step 5 (built, provisional) |
| D27 | The engine demo (chat 13): it lives in this repository (one tarball, the workflow checks the engine out), and it declares the engine's system libraries itself with `@link`, the script checking that list against rustc | step 6 (built, provisional) |
| D28 | C pointers (chat 13): written `Ptr<T>`, a type of its own; made by `List<T>.as_ptr()`, a real builtin with methods; any `Ptr<T>` may be NULL, raw C style (`is_null()`, `0 as Ptr<T>`), no traps | slice 2a (2a-1 and 2a-2 built, provisional) |
| D29 | Pointees and pointer casts (chat 13, decided 2026-12-09): a `Ptr<T>` may point to a number, a `bool`, another pointer or a handle, and any pointer type may be cast to any other, C style; a struct, an enum, a string, a list, an optional or a function type is refused as a pointee until slice 3 | slice 2a-2 (built in chat 14, provisional) |
| D30 | C strings, Rust's way (chat 14, decided 2026-12-10 after asking how Rust does it): a `c"..."` literal first, a static NUL-terminated `Ptr<u8>`, then an explicit copy `s.to_cstr()` for a string made at run time; a Ubel string is not made NUL-terminated | slice 2b-1 (the literal, built in chat 14, provisional) and 2b-2 (the copy, not started) |
| D31 | FFI is LOW only (chat 15, decided 2026-12-11, after the question where the `s.to_cstr()` copy lives): an extern call and a `Ptr<T>` value only inside `@tier(low)` functions; an `extern type` handle is a plain value in any tier; enforced in sema as a TIER error, not only in the emitter | step 1 (the migration of tests, examples and the engine demo) built in chat 15 (the migration, the 28 front-end tests and the rule, TIER-019 and TIER-020), provisional |

### D13. The form of the keyword
Alternatives: a block `extern { fn ... }` (Rust and Go style, could later take a library name), or both.
Chosen: the per-function form now. It is the smallest parser change, each declaration carries its own
attributes, and a generated list works for the engine's 1601 exports. The block form can follow as sugar that
desugars to a list of per-function declarations, so nothing is lost by waiting. When it arrives it should copy
Rust 2024: `unsafe extern { safe fn ... }`, with the library name as `extern("m") { ... }` (the string slot is
deliberately left free for that).

### D14. Symbol naming
Ubel functions are emitted as `@ubel_<name>`, so a Ubel `fn abs` can never clash with libc's `abs`; an
extern's IR name is the C symbol itself. Alternatives: no rename at all, or a string after the keyword
(`extern("sym") fn ...`, rejected because that slot is reserved for the block form's library name). A name
that is a Ubel keyword (`match`, `type`, `fail`...) can be declared under another name and renamed.

### D15. Type spellings
Chosen: `i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`, `void`, and (option B, decided 2026-12-01) `float` and `double`,
which mean what they mean in C. `int`, `long`, `uint`, `ulong`, `short`, `ushort`, `byte`, `ubyte` are refused (PARSE-004,
in the parser) with a message naming the spelling to write. Reason: Ubel's `int` is 64-bit and
a C `int` is 32-bit, so `extern fn abs(x: int) int` would compile and be wrong on the ABI (small values appear
to work on x86-64, a negative result comes back with garbage in the upper half). The other rules considered:
accept every spelling as it is, or accept only the aliases that match C on every target (`byte`, `uint`,
`float`, `double`).

**Decided by the owner on 2026-12-01 (provisional): accept `float` and `double` too.** A float literal is a `double`,
and `f32`, `f64`, `float` and `double` are separate types in sema: `let x: f64 = 1.5` and `f(1.5)` for an `f32`
parameter are both rejected (TYPE-101), and there is no float literal suffix (`1.5f64` lexes as two tokens). Integer
literals adapt to the expected width; float literals do not. With `double` a literal needs no cast
(`extern fn cbrt(x: double) double` is called as `cbrt(27.0)`); with `f64`, `float` or `f32` it does (`cbrt(27.0 as
f64)`). `double` and `f64` stay different types inside Ubel code, so a value of one does not go to a parameter of the
other without `as`. The emitter already lowers `float` to LLVM `float` and `double` to `double`, so the names mean
C's. Typing float literals from context stays a separate language decision, not made here.

### D16 and D17. Pointer width
Ubel's `usize` and `isize` are 64-bit on every target today (`ty_of_type` maps them to `U64` and `I64`; the
interpreter backs `usize` with `u64`; example 35 documents `usize` as a `u64` alias). On the 32-bit targets
(the `-m32` suite, the armv7 build) a C `size_t` or a pointer held as an integer is 32-bit, so a 64-bit
`usize` in a signature silently mismatches. The owner chose to make them pointer-width everywhere.
Reasoned, and built in step 4a: sema and the interpreter keep modelling 64 bits (the host's width) and only a 32-bit
native build narrows it, the way `size_t` does in any 32-bit C or Rust build; a literal above `u32::MAX` in a
32-bit build is refused by the emitter (for `isize`, above 2147483648).

The emitter was target-neutral on purpose (the comment at the size trick in `emit.rs` says one `.ll`
is right for both widths), so it had to learn the width. Built in step 4a, as chosen: the driver runs clang once with the same flags
(`-dM -E`, reading `__SIZEOF_POINTER__`) and passes the answer to the emitter, so the two cannot disagree;
`ubel-llvm emit` takes an explicit `--ptr-bits` (default 64). The cost is that a `.ll` stops being valid for
both widths. Alternatives: keep the IR neutral and normalise `usize` after every operation (riskiest), or an
explicit flag only (a silent wrong build when `-m32` is given without it).

### D18. Tier of an extern fn
The call rule is "a callee must be at the caller's tier or lower", so only LOW is callable from HIGH, MID and
LOW. An extern fn is LOW; writing another `@tier` on one is a parse error. The parser gives it a synthesized
`@tier(low)`, which also stops a `@tier(...) { }` block from retiering it (`has_own_tier` sees it).

### D19. Call safety
The owner's answer was "whatever Rust does". Rust: a function declared in an extern block is unsafe to call
unless it carries the `safe` qualifier; since Rust 2024 the block itself must be written `unsafe extern`, and
items inside may be marked `safe`. Mapped to Ubel's per-function form: `extern fn` needs an `unsafe` context to use, `safe extern fn` does not. The
owner confirmed this spelling on 2026-11-30, over `unsafe extern fn` with a plain `extern fn` safe, and over
always writing one of the two. No `unsafe extern` ceremony on a single function; the block form should have it.

Built in step 2 (provisional):

- `DefKind::Function` has a flag `needs_unsafe`, set in name resolution for an `extern` marker without the `safe`
  argument.
- `unsafe { }` in expression position used to be an ordinary block in the AST, so `let a = unsafe { labs(-3) }` could
  not be told from `{ labs(-3) }`. It is now its own node, `ExprKind::Unsafe(&Block)` (the owner chose a node over a
  span list on `Program` and over the statement form only). Every pass walks it as it walks `Block`; the emitter
  refused it until step 3a, which lowers it (`61_unsafe_blocks.ubl` runs against the interpreter; `u_unsafe_expr.ubl` keeps the
  one shape still refused). The statement form is still
  `StmtKind::Unsafe`.
- `tier_check.rs` counts the enclosing unsafe blocks. Any mention of a `needs_unsafe` function at depth 0 is
  `TIER-018`, once per mention. Any mention, not only a call: a pipe stage (`n |> labs`) is a call without
  parentheses, and a bare name would take the function out of the block.
- The context is lexical, as in Rust. A closure written inside an unsafe block inherits it (provisional), and a closure
  that calls an extern inside the block may be called anywhere; a plain `{ }` block is not an unsafe context; the
  context ends with its block. A function would not inherit it, but Ubel has no nested function items (a `fn` inside
  a block starts a closure), so nothing resets the counter; if nested functions are ever added they must.
- Not covered: an extern reached by a module path (externs are single-file for now).
- Found: a `unsafe { e }` at the end of a function body is the statement form and has no value, and sema does not
  check a function body for a missing result (a known gap). Write `return unsafe { e }`.
- Found: borrow, move and outlives checking keep a block-valued expression as one opaque unit (`cfg.rs`), so they do
  not look inside `unsafe { }` in expression position, as for a plain `{ }` block; the statement form is inlined and
  is checked. A read of `n` in `let y = unsafe { n }` is invisible to the borrow check while a `&mut n` is live. That is
  existing behavior for blocks; step 2 keeps `Unsafe` identical to `Block` and three tests in `extern_unsafe.rs` pin it,
  so improving it later is one change in each list.

### D20. The interpreter
`ubel run` (and every other entry through `Interpreter::run_program`) refuses a program that declares an
extern, before running anything: "this program declares extern items (...): only `ubel build` can use them".
`ubel check` still accepts it. Alternatives: refuse at the call (late, after output), or a host-function
registry (a public API that belongs to engine step 3). The refusal is also what keeps a body-less function from
running as an empty function and printing blanks, the hazard found in chat 10.

### D21 and D22. Opaque handles and NULL
Chosen: `extern type Name`, not plain `usize` (all handle kinds interchangeable) and not newtype structs
(boilerplate, and each handle an object). It desugars to an empty struct with the marker, so sema already
treats it as a distinct named type; the emitter will lower values of it as pointer-width integers
(step 5). Checked in step 1: sema accepts an empty struct, `T?` on a handle, and a LOW function taking and
returning one.

NULL: a plain `Counter` is non-null and a NULL return from C traps at the boundary; `Counter?` may be NULL,
represented as the pointer itself with 0 meaning none, so it costs nothing. The engine's contracts need both
(`mid_ecs_world_new` never returns NULL; `mid_ecs_world_free(NULL)` is a documented no-op;
`mid_net_player_event_new` returns NULL on a null pointer or invalid UTF-8). The emitter's optionals are
limited today (pointers and boxes, only `==` and `!=`), so `T?` on a handle is a new niche case there.

Status (chat 13): the plain handle is built (section 17); `T?` on a handle is still refused.

### D23. Linking
The driver puts `--` arguments before `program.ll` and the runtime sources. **Verified with GNU ld 2.42 through
gcc (not through `ubel build`):** a library placed before the source it serves gives "undefined reference";
lld and ld64 accept that order, which is why Termux and macOS would hide it. So the driver moves all `--`
arguments after the sources (flags such as `-m32` apply to the whole command wherever they sit; only
libraries are order-sensitive) and turns each `@link("name")` into `-l<name>`, after the sources, in
declaration order, deduplicated. `@link` is valid only on an extern declaration. No static or dynamic kind
(the linker decides); `-L` stays on the command line. Library names move into the block form later.

### D24. Tests and demo
All three: Rust integration tests (`crates/ubel_llvm/tests/build.rs` with a tiny C library), a new
`ffi_NN_name.ubl` example category in `run_equiv.sh` (a sibling `.c` file and the expected output in
comments, so FFI runs under `-m32`, ASan and GC stress), and a manual-dispatch GitHub Actions workflow that
builds the real `mid-ecs` staticlib and runs a Ubel world-lifecycle demo. The real engine crates cannot be
built in the development sandbox (the `FfiSpan` source needs Rust 1.87 and the sandbox has 1.85). Chat 13 measured that
again: with `is_multiple_of` replaced by a remainder test in the two places of `mid-collections/src/ffi_span.rs`, on a
scratch copy, the real `mid-ecs` builds on 1.85, so the demo script was run against the real engine in the sandbox
(section 19); the Actions runner has a current Rust and needs no change.

## 4. How an extern is represented (the contract for later steps)

There is no extern node in the AST. The parser desugars, and marks the result with an attribute named
`extern`, which user code cannot write (`@extern` does not parse: `extern` is a keyword and an attribute name
must be an identifier; `tests/fixtures/err_extern_attribute_forged.ubl` and a parser test pin this).

| Source | AST |
|---|---|
| `extern fn f(...) T` | `FunctionDecl`: empty body, `tier = Low`, attributes = the user's, then a synthesized `tier(low)` (only if none was written), then `extern` |
| `safe extern fn f(...) T` | the same, with the marker attribute `extern(safe)` |
| `extern type X` | `StructDecl`: no members, no generics, attributes = the user's, then `extern` |

Later steps find an extern by `attributes.iter().any(|a| a.name == "extern")` and a safe one by the argument
`safe`. `@link_name` and `@link` are ordinary attributes read by the driver and emitter.

Consumers in step 1: the interpreter refuses (`eval/mod.rs`, top of `run_program`); the emitter refuses
(`signature()` for a function, the struct pass for a type); sema sees an ordinary LOW function with an empty
body and an ordinary struct (it has no missing-return check for empty bodies, which is also why the
interpreter had to be guarded).

## 5. Build order and status

Each step is applied before the next is started, and each is verified on a fresh clone with the real applier.

| Step | What | Status |
|---|---|---|
| 1 | The `extern` token (core lexer), the parser (`extern fn`, `safe extern fn`, `extern type`), the markers, the `ubel run` refusal, the emitter refusals, fixtures, tests, this document | **delivered in chat 11** |
| 2 | Sema: the unsafe rule (`needs_unsafe`, the depth counter, `ExprKind::Unsafe`, TIER-018) with fixtures and tests | **delivered in chat 12** |
| 3 | The emitter (step 3a): scalar externs compiled (`declare`, sign and zero extension at the declaration and at every call, `@link_name`, the D14 rules, the D15 spellings in the parser, `unsafe` as a statement and as an expression), the Rust tests | **delivered in chat 12** |
| 3b | The driver (step 3b): the `--` arguments after the sources, `@link("name")` to `-l`, the `ffi_` example category with sibling C files and `// out:` lines | **delivered in chat 12** |
| 4 | Step 4a, pointer width: the clang query, `--ptr-bits` and `--long-bits`, `usize` and `isize` in the emitter (and in extern signatures), the `-m32` tests | **delivered in chat 12** |
| 4b | `c_long` and `c_ulong` (D25) | not started |
| 5 | Handles (step 5): `extern type` lowered as a pointer-width integer, the NULL trap on an extern result and on a cast, `as` both ways, the refusals, the `ffi_05_handle` example, `extern_handles.rs` | **delivered in chat 13** |
| 5b | `T?` on a handle: the NULL niche of D22 (the pointer itself, 0 for none) | not started |
| 6 | The demo: the real `mid-ecs` world lifecycle (`engine/world_lifecycle.ubl`, `run_engine_demo.sh`, `engine_demo.rs`, `ubel-engine-demo.yml`) | **delivered in chat 13**; the script ran against the real engine in the sandbox, the first run on a runner (x86_64 and aarch64) built the engine and failed in the script, on colour codes; fixed in step 6b, and the second run passed on both runners (run #2 on `516a2b5`) |
| 7a | Slice 2a-1 (D28): `Ptr<T>`, a raw C pointer, in sema: the type, `List<T>.as_ptr()`, `is_null()`, the interpreter's message, `ptr_type.rs` | **delivered in chat 13** |
| 7b | Slice 2a-2 (D28, D29): the emitter lowers `Ptr<T>` (extern signatures, `as_ptr`, `is_null`, pointer casts; printing, an optional pointer and a pointer to a struct, string, list or `void` refused), the `ffi_06_buffers` example with a C file, three `u_ptr_` refusals, `ptr_native.rs` | **delivered in chat 14** |
| 7b2 | The engine demo grows the two-call `children` listing (a parent and three children, `set_parent`, `children` with a NULL buffer, then a `List<u64>` of the size it returned), and `parent` through an out-pointer | **delivered in chat 14** (section 23): passes against the real engine in the sandbox; the workflow has not run it yet |
| 7c | Slice 2b-1 (D30): the `c"..."` literal, a static NUL-terminated `Ptr<u8>` written as in Rust (lexer, parser, sema, interpreter message, emitter; `cstring_literal.rs`, `cstring_native.rs`, `ffi_07_cstrings`) | **delivered in chat 14** (section 24) |
| 7d | Slice 2b-2 (D30): `s.to_cstr()`, a NUL-terminated copy of a string made at run time, and reading a C string back; needs design questions and an allocation story first; it waits for the LOW design (D31) | not started |
| 7e | D31 step 1: tests, examples and the engine demo call C through small `@tier(low)` functions (passes with and without the rule) | **delivered in chat 15** (section 25) |
| 7f | D31 step 2: the 28 front-end tests in `crates/rd_parser/tests` (cstring_literal, extern_decls, extern_unsafe, ptr_type) migrated by a patch, passing with and without the rule | **delivered in chat 15** |
| 7g | D31 step 3: the rule itself, a TIER error in `tier_check.rs`, with its refusal tests (`crates/rd_parser/tests/low_only.rs`) | **delivered in chat 15** |

## 6. The slices after the first (proposed, not decided)

1. Scalars and handles (steps 1 to 6 above). Demo: create a world, spawn and despawn entities, count, free.
2. Raw buffers (pointer plus length, in and out) and C strings. In progress (chat 13, section 21): the pointer type first (2a-1, built), then the emitter (2a-2, built in chat 14, section 22), then C strings: the `c"..."` literal (2b-1, built in chat 14, section 24) and the copy (2b-2, which waits for the LOW design: D31, section 25).
3. Pointers to `repr(C)` structs, including reading `FfiSpan` data.
4. By-value structs for mid-math, through clang-compiled C shims generated from headers (hand-written IR
   cannot get the per-target ABI classification right). The engine has hand-written headers for ecs, net, log,
   editor and platform, none for mid-math, and no cbindgen, so this slice needs a generator.
5. Callbacks, then C calling Ubel.

## 7. Findings that shaped the design (2026-11-29)

Counts are rough regex counts over a shallow clone of `Mid-D-Man/mid-engine` at its head that day.

- **mid-math is mostly not scalars.** Only 117 of 1601 exports (7%) have an all-primitive signature (95 of
  mid-math's 1339). Most of mid-math passes small vector structs by value (`CI32x4 { v: [i32; 4] }`, `Cf32x4`,
  `BVec3 { x, y, z: bool }`); my two struct counts disagree (531 and 1112 for mid-math), so read it as "most".
  This corrects the chat 10 handover's "parameter types are overwhelmingly scalars".
- **What slice 1 reaches:** 39 of mid-ecs's 69 exports take only scalars and opaque handles (`world_new`,
  `free`, `spawn`, `despawn`, `is_alive`, `entity_count`, ...), 21 of mid-net's 58, and 14 of mid-log's 21 are
  all-primitive. Enough for the world-lifecycle demo.
- **The `FfiSpan`** (`crates/mid-collections/src/ffi_span.rs`): `#[repr(C)] { ptr, stride, count }`, three
  pointer-width words, with a mutable twin. A mid-net buffer has stride 1, a mid-ecs component column has
  stride `size_of::<T>()`. It is handed out through an out-pointer (`out_span: *mut FfiSpan`) with an `i32`
  status, not returned by value. It has no lifetime: it is valid only until the next call that can reallocate
  or reorder that storage (spawn, despawn, insert, remove, applying a command queue); the mutable one stamps
  the whole column as changed when it is handed out. That is a borrow with an invalidation rule, a natural fit
  for Ubel's LOW borrow rules later (a note, not a proposal).
- **The lexer is in `crates/core`**, so a keyword is not an rd_parser-only change: three core lexer files plus
  four recovery lists in rd_parser. The chat 10 handover said "rd_parser only". There is still no AST change.
- **The link-line order problem** (D23) and **the 64-bit `usize`** (D16) were not in the handover.
- **Float literals** (D15's open question).
- `fail` is a keyword (`try`, `catch`, `fail`), so a C parameter named `fail` cannot be declared under that name.

## 8. Verification of step 1

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: a 32-bit or ARM run of
anything new (step 1 touches no code generation), the GC stress and the langbench chain (the runtime and the
generated code are untouched), a Rust other than 1.85, the crates that need a newer Rust (`lsp`,
`wasm_playground`), and the syntax-highlighting and keyword lists outside the parser (the LSP and any editor
grammar do not know `extern` yet; `docs` EBNF is not updated).

## 9. Verification of step 2

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: a 32-bit or ARM run of anything
beyond `run_equiv.sh` (step 2 touches no code generation), the GC stress and the langbench chain, a Rust other than
1.85, `lsp` and `wasm_playground`, and the editor grammars (they know neither `extern` nor an unsafe expression).

## 10. Step 3a: what the emitter does with an extern (provisional)

- **Signature.** Parameters and the result may be integers spelled by width, `f32`, `f64`, `float`, `double` and `bool`;
  `void` is allowed as a result only. Everything else (strings, structs, lists, optionals, function types) is refused
  as "not supported yet" until slices 2 to 5 give it a layout, and `usize` and `isize` wait for step 4.
- **The D15 spellings** (`int`, `long`, `uint`, `ulong`, `short`, `ushort`, `byte`, `ubyte`) are refused in the parser
  (`check_extern_type` in `parse_decl.rs`, PARSE-004 through `illegal_in_extern`), so `ubel check` rejects them and no
  new diagnostic code or sema change was needed. A discard parameter (`_: int`) and the result type are checked too.
- **Declaration.** One `declare` per C symbol, written into the emitter's `decls` set. `signext` or `zeroext` goes on
  `i8`, `i16`, `u8`, `u16` and `bool` (`zeroext i1`), at the declaration and at every call, because C's calling convention
  has the caller extend a narrow integer and the callee rely on it. `i32`, `u32`, `i64`, `u64`, `f32` and `f64` take none.
- **Symbol.** The Ubel name, or the string of `@link_name`. A name starting `ubel_` or `llvm.` is refused (the emitter
  declares only those), and so is anything that is not a C identifier. Two externs for one symbol must have the same
  `declare` line, otherwise the build stops. An extern is never emitted as `@ubel_<name>`, and its empty body is skipped.
- **`unsafe { }`.** The statement form lowers as a block. The expression form lowers its statements in order and takes
  a last expression as the value; an empty one, one that does not end in an expression and one that returns before its
  value are refused. The safety rule is sema's (step 2); the emitter only lowers.
- **Refused on purpose.** A function that gives a value and ends in an `unsafe { e }` statement: `ubel run` returns `e`,
  native code would fall off the end. Write `return unsafe { e }`. A closure ending that way is void natively (sema types
  it so), so using its value is already refused ("this expression has no value").
- **Not in 3a.** `@link("name")` and the order of `--` arguments are step 3b. libm is already linked by the driver
  (`-lm` after the sources), and a C object file can be passed as `-- file.o` today because an object may come before
  the sources, which a library may not (D23). The tests use that to link a small C file.
- **Found.** glibc's `cbrt(27.0)` is `3.0000000000000004`, so the run test uses `fabs` and `hypot`, which are exact; a
  test that calls the C library tests the C library.

## 11. Verification of step 3a

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: GC stress with ASan and langbench
(programs without externs emit the same IR), the new build-and-run tests at `-m32` or on ARM (they use the host width),
a Rust other than 1.85, `lsp` and `wasm_playground`, and the editor grammars.

## 12. Step 3b: linking (provisional)

- **The protocol between the emitter and the driver.** For each `@link("name")` on an extern the emitter writes a line
  `; ubel-link: name` at the very top of the IR, once per name, in declaration order. The driver reads only that leading
  comment block (`driver::link_libs`), so a string in the program can never be taken for one, and turns each name into
  `-l<name>`. A name is letters, digits and `_ . + -`, not starting with `-` (`driver::is_lib_name`): the emitter reports
  anything else as an error, and the driver drops it, so IR that did not come from the emitter cannot add a flag. A
  `.ll` made by `ubel-llvm emit` carries the lines too, so building it by hand shows what to link.
- **Checks.** `@link` is valid on an `extern fn` only, takes exactly one string, and may be repeated on one extern.
- **The command line.** Sources (`program.ll` and the runtime), then the user's `--` arguments, then `-o`, then one
  `-l<name>` per `@link`, then `-lm` (last, because a library may need it). `-L` has no attribute: it stays an argument
  after `--`. Before 3b the `--` arguments stood before the sources, where GNU ld rejects a library or archive (verified
  with gcc and ld 2.42 in step 1; now through `ubel build`, by a test with a real static library). lld and ld64 accept any
  order, so the fix shows only on GNU ld.
- **The `ffi_` category.** `crates/ubel_llvm/examples/ffi_NN_name.ubl` is a program with externs. The interpreter refuses
  those, so the expected output is written in the file, one `// out: <text>` line per line printed (`// out:` alone is an
  empty line), and the C side is the sibling `ffi_NN_name.c`, if any, passed to clang after the sources: `-m32`, the
  sanitizers and the GC stress setting apply to it too. `run_equiv.sh` builds each at -O0, -O2 and under ASan and UBSan;
  `run_ubel_build.sh` builds each with the real `ubel build ... -- file.c`. There are three: `ffi_01_scalars` (every scalar
  type across the boundary, with a C file), `ffi_02_libc` (libc and libm, no C file) and `ffi_03_link` (`@link`).
- **What no example pins.** `c` and `m` are linked by default, so on a stock toolchain `ffi_03_link` cannot fail for want
  of `-lc` or `-lm`: it pins that the attribute is accepted and the lines are read. The `$libs` expansion in
  `run_equiv.sh` is therefore not proven by any example; the driver's is, by `ffi_link.rs`, which builds a static library
  and links it through `@link` and `-L`, and also as `libffilink.a` after `--`.
- **Found by the `-m32` run.** `labs` takes a C `long`, which is 32 bits at `-m32`, so declaring it `(x: i64) i64` is wrong
  there: the call passed two words, the C function read one, and the program printed `-12884901885`. `llabs` takes a
  `long long`, 64 bits on every target, and the examples and the run test use it. An extern signature states the C ABI
  width and Ubel cannot check it; `long` and `unsigned long` have no Ubel name that follows the target (D15 refuses
  `long` and `ulong` because they would claim a width). Decided on 2026-12-01 (D25, section 15): `c_long` and
  `c_ulong`, built in step 4b.
- **Not in 3b.** Static or dynamic kinds for `@link` (D23 says none), a way to say where a library is, pointers and
  strings (slices 2 to 5), `usize` (step 4).

## 13. Verification of step 3b

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: macOS, lld and ld64 (any order
works there, so the ordering fix is untested on them), GC stress with ASan and langbench, ARM, the new build tests at
`-m32`, a Rust other than 1.85, `lsp` and `wasm_playground`, and the editor grammars.

## 14. Step 4a: target widths (provisional)

- **The target.** `ubel_llvm::Target { ptr_bits, long_bits }`, default 64 and 64 (`target.rs`). `compile_for(source,
  &target)` emits for it; `compile(source)` is `compile_for` with the default, for callers that have no target (the
  interpreter comparison, the wasm demo, whose programs use no `usize`).
- **Asking clang.** `target::query(compiler, extra_flags)` runs `clang <target flags> -dM -E -x c -` and reads
  `__SIZEOF_POINTER__` and `__SIZEOF_LONG__`. Only the arguments that can change the target are passed (`-m*` except
  `-mllvm`, `--target=*`, `-target X`, `-arch X`), so a `.c`, an archive or `-l` after `--` is never read by the
  preprocessor. A width that is not 32 or 64 is `None`, not a guess. The driver asks the compiler it will link with and
  uses the default if it cannot answer, so a program that is wrong is still blamed first; a compiler that cannot run
  its own preprocessor cannot build either.
- **The command line.** `ubel-llvm emit --ptr-bits 32|64 --long-bits 32|64` (default 64; anything else is a usage
  error). `run_equiv.sh` asks clang with `EXTRA_FLAGS` and passes both, so `-m32` emits for 32 bits.
- **The emitter.** `usize` and `isize` are 32 bits when `ptr_bits` is 32 and 64 otherwise, in every position,
  including extern signatures, where they are C's `size_t` and `ptrdiff_t` (step 3's refusal is lifted). `int`, `long` and
  `i64` stay 64-bit. A literal that does not fit is refused at 32 bits: above 4294967295 for `usize`, above 2147483648
  for `isize` (so `-2147483648` fits). `long_bits` is carried but unused until step 4b.
- **Two mappings.** The emitter maps a type in two places: `ty_of_type` (a written type) and `ty_of_sema` (a type sema
  inferred, such as a closure's result). Both follow the width. The second was missed at first and found by example 35 at
  `-m32` (a function returning `fn(u8) usize`), then pinned by `a_closure_that_gives_a_usize_follows_the_width_too`.
- **One sema edit.** `finish_int_literals` now records a literal in an `isize` context, as it does for `usize`. The first
  `-m32` emit found why: `b + 1` with `b: isize` lowered the literal as 64-bit, because `isize` had been the default int
  and needed no entry. The interpreter reads an `Isize` literal as the default int (`Value::Int`), and at 64 bits the
  emitter gives `i64` as before, so nothing else changes.
- **Equivalence.** Sema and the interpreter model 64 bits, so an example that computes a `usize` above 2^32 would differ
  at `-m32`. `62_usize_width.ubl` keeps its values inside 32 bits and runs against the interpreter at both widths, with
  a struct holding a `u8`, a string, a `usize` and an `isize` and an allocation loop. `ffi_04_size` calls C's `size_t` and `ptrdiff_t`
  at both widths with a C file built under the same flags. `u_extern_usize.ubl` was re-aimed at a list in an extern
  signature (the name stays; it began as the `usize` refusal). Example 35 had passed a `usize` of 10^12 to a closure maker;
  it passes 10^6 now, because the first `-m32` run refused the literal, as designed, and the `usize` it subtracts 1 from is
  7, not 0, because that wrap is 2^64-1 to the interpreter and 2^32-1 to a 32-bit build.
- **Tests.** `target_width.rs`: clang's macros read for LP64, ILP32 and LLP64 and a 16-bit pointer refused, the flag
  filter, the CLI flags and bad widths, clang's own answers for the host, `-m32`, 64-bit Windows (64-bit pointer, 32-bit
  long) and armv7 Android, the IR at both widths, the literal limits, and real builds at the host width and at `-m32` (a
  struct layout, and a C object with `size_t` and `ptrdiff_t`), skipped where a 32-bit program cannot run.

## 15. D25: C's `long` and `unsigned long` (decided 2026-12-01, not built)

The owner chose target-following spellings (option B) and, over a fixed 64-bit type that the native build narrows at the
boundary, **a real target-dependent type in sema**. Measured first:

- A C `long` is 8 bytes on 64-bit Linux and macOS, 4 on 32-bit targets (x86 `-m32`, armv7 Android, wasm32) and **4 on
  64-bit Windows**, so it is not the pointer width; `int` is 4 and `long long` is 8 everywhere.
- Ubel's `as` narrowing wraps, identically in the interpreter and native code: `5000000000 as i32` is `705032704`.
- A full primitive integer type touches a lot: `isize` appears at about 60 sites in 12 files, 24 of them in
  `type_infer.rs`, which the traits chat also edits. That is the size of this step, which is why it is 4b and not part of 4a.

Sketch, to be confirmed before building: names `c_long` and `c_ulong`; two sema integer types with no width of their
own, distinct from `i64` and `u64` the way `int` and `i64` are distinct today; the emitter resolves them in `ty_of_type`
from `Target::long_bits`, so everything downstream sees an ordinary width and arithmetic wraps at the target's width,
as C's does; a literal's range is checked by the emitter against the real width; the interpreter needs nothing, because it
refuses extern programs. Open: whether the names may be written only in extern signatures (a value of that type then
comes from an extern call and is cast with `as`) or anywhere (struct fields and locals, where the interpreter would need a
model).

## 16. Verification of step 4a

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: macOS, Windows and wasm32 builds (the
widths are read from clang's macros for them in `target_width.rs`, but nothing was linked), ARM, GC stress with ASan and
langbench, a Rust other than 1.85, `lsp` and `wasm_playground`, and the editor grammars.

## 17. Step 5: handles (D21, D22, D26; provisional)

`extern type Name` is lowered. Sema is unchanged and still sees a distinct named type; the emitter keeps the names in
`Emitter.handles` (no struct id, no layout) and gives every value of such a type the type `handle_ty()`: an unsigned
integer as wide as a pointer, `i32` on a 32-bit target and `i64` otherwise (the width comes from `Target`, section 14). The
collector never traces it, and a C pointer travels in the register an integer of that width uses. The owner chose the
rules one question at a time in chat 13 (D26, all provisional):

| Question | Chosen | The other options |
|---|---|---|
| Where may a handle live? | Anywhere an integer can: locals, parameters, results, struct fields, list elements | locals, parameters and results only; fields but not lists |
| What may `as` do? | Both directions, C style: `h as usize`, `n as Counter` | refuse every cast; handle to integer only |
| What does `0 as Counter` do? | It stops the program, as a NULL result from C does: a plain handle is never NULL (D22) | let the cast pass 0 through; drop the NULL trap |
| May a handle be printed? | Refused ("printing a handle"): write `h as usize`. Rust's raw pointers have no `Display` either (only `{:?}` and `{:p}`); Ubel has no format specifiers | print the address as an unsigned number |

What the emitter does, all of it in `crates/ubel_llvm/src/emit.rs` (no change to core or rd_parser, so nothing conflicts
with the traits chat):

- An extern fn whose declared result is a handle gets a check after every call: `icmp eq` 0 then `ubel_panic` with
  "the extern fn `f` returned NULL, but its result type `Name` is not optional" (exit status 1). Parameters are not
  checked: only an extern result or a cast can give a handle, and both are.
- A cast to a handle type is an ordinary integer cast (zero extension or truncation to the pointer width) followed by
  the same check: "a handle that is not optional cannot be NULL (the integer cast to an extern type was 0)". A cast
  from a handle to an integer has no check. A handle is unsigned, so at 32 bits `h as i64` widens by zero extension.
- `==` and `!=` compare the integers. A handle in a struct field or a list is an integer there (no mask bit for the
  collector, 4 or 8 bytes).
- Refused with "not supported yet": a struct literal of an extern type (`Counter {}`, which sema accepts); an
  attribute on an extern type; `Counter?` written anywhere (parameter, result, field, annotation) or inferred (`pop`
  and `first` on a list of handles); printing, interpolating or printing a list of handles.
- Sema keeps two handle types apart, rejects `c + 1` and an integer where a handle is wanted, and accepts every
  refusal above, so `ubel check` passes where `ubel build` refuses.

Known limits (not fixed):

- **Printing is refused only where sema knows the type.** Sema gives no type (`<unknown>`) to a field read inside
  `with arena` and to one made through a `&Struct` parameter, so `println(p.h)` there is not refused and prints the
  address as an unsigned number. Nothing unsafe happens. A total refusal needs a distinct handle type inside the
  emitter (every `match` on `Ty`, every size and layout site), which is a step of its own.
- No ownership check: freeing a handle twice or using it after the free is the program's bug, a handle in a dead
  GC object leaks the C object, and `mid_ecs_world_free(NULL)` is not reachable from a plain handle.
- `T?` on a handle waits for the niche (the pointer itself, 0 for none); the emitter's boxed optional is not used for
  it, so the two cannot be mixed up later.
- Checked at 64 and 32 bits on x86 only; a handle is an integer in the IR, which is the same register as a pointer on
  x86-64, 32-bit x86 and AArch64, but nothing was linked for aarch64, macOS, Windows or wasm32.

## 18. Verification of step 5

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: the real engine crates (the step 6
demo is where a real C library is first linked), aarch64, macOS, Windows and wasm32 builds, the whole suite in
`GC_STRESS` mode, and the printing of a handle through `with arena` and a `&Struct` parameter (a known gap, above).
Checked beyond the tests: `ffi_05_handle` passes under ASan+UBSan at -O0 and -O2 in `run_equiv.sh` (both widths) and,
run by hand, with the collector forced before every allocation (`UBEL_GC_STRESS=1`: 5 collections for its 5
allocations) at 64 and 32 bits, with the same output.

## 19. Step 6: the engine demo (D24 stage 3, D27; provisional)

A Ubel program linked against the REAL `mid-ecs` of Mid-D-Man/mid-engine. Three files in this repository and one
workflow file, which is uploaded by hand like the others:

| File | What |
|---|---|
| `crates/ubel_llvm/engine/world_lifecycle.ubl` | the demo: a new world, three spawns, a despawn, `is_alive`, a second despawn, the count, the change tick, then (slice 2a-2, section 23) a parent with three children, the two-call `children` listing into a `List<u64>`, the engine's too-small status and `parent` through a one-element list, free. A folder the example sweeps never read, because it needs the engine's static library |
| `crates/ubel_llvm/scripts/run_engine_demo.sh` | builds the engine, checks the `@link` list, builds and runs the demo, compares its output with the `// out:` lines |
| `crates/ubel_llvm/tests/engine_demo.rs` | 17 tests that need no engine: 9 on the demo and 8 that run the script with a fake `cargo` and a fake `ubel` (below) |
| `.github/workflows/ubel-engine-demo.yml` | manual dispatch; inputs: the engine branch (default `main`), the compiler, the `-O` level; x86_64 and aarch64, like `ubel-build.yml` |

By hand: `cargo build --release -p ubel_stratum_cli`, a checkout of the engine, then
`bash crates/ubel_llvm/scripts/run_engine_demo.sh --engine PATH_TO_ENGINE`. Exit status 0 when the program printed what
the demo says, 1 for an engine, link or output problem, 2 when the script was not started properly (no engine, no ubel,
not Linux). The engine build is kept in `OUT_DIR`, so a second run only builds the demo.

The owner decided two things, one question at a time (D27, provisional): the demo and its script live in this
repository (one tarball; the workflow clones the engine), over the engine repository or a split; and the demo declares
the system libraries itself with `@link` (`gcc_s`, `util`, `rt`, `pthread`, `dl`, after `mid_ecs`), over having the script
derive them from rustc or passing none. The script keeps that list honest: it takes `native-static-libs` from the same
`cargo rustc` build that makes `libmid_ecs.a` and names, before the linker has the chance, a library the demo does not
declare (`m` and `c` are always linked). A library declared but not named is only noted.

What the demo prints is sixteen lines (nine until slice 2a-2), each of them something the engine documents: the counts 0, 3 and 2, `is_alive` true
and false, `despawn` 0 (`Ok`) and -2 (`NotAlive`), both survivors alive, and the change tick advancing by one; since slice 2a-2 also `set_parent` 0 three times, the child count 3 from a NULL buffer and again from a filled one, the children in the order they were added, -5 (`BufferTooSmall`) for a buffer of two, the parent read through an out-pointer and -4 (`NotFound`) for an entity with none. The entity
numbers are not printed: how an entity is packed into its `u64` is the engine's business.

The tests in `engine_demo.rs` pin what can be checked without an engine: the `declare` lines the demo makes (eleven since slice 2a-2) (a world
is an `i64` handle, `bool` is `zeroext i1`, a count is `size_t`), the same at 32 bits (a world and a count shrink, an
entity stays 64 bits), the order of the `@link` lines (the engine first, then what it needs), the NULL check on the world
the engine gives back, that the pointers of the hierarchy calls are integers of the pointer width with the capacity a `size_t`, and that `0 as Ptr<u64>` is not trapped (slice 2a-2), that every `println` has its `// out:` line, that every `@link` is alone on its line in the form
the script reads, and that the script is valid bash. Eight more run the script itself, from step 6b: with a `cargo` that prints rustc's note
the way a runner does (colour codes included) and a `ubel` whose program prints the demo's `// out:` lines, they pin that a
plain note and a coloured one pass, that cargo is told not to colour, that a library the demo does not declare is named,
that something that is not a `-l` library fails, that a missing note fails, that an engine that does not build fails with
the end of its log, that a different output fails with a diff, and that no engine is a start-up error (exit 2).

Measured in the sandbox (Rust 1.85, the scratch copy above): the staticlib builds in about a minute and is 15.8 MB,
rustc names `-lgcc_s -lutil -lrt -lpthread -lm -ldl -lc`, and the demo prints its nine lines (sixteen since slice 2a-2, section 23). On glibc 2.39 it also links
with none of those libraries or with all of them, since `libutil`, `librt`, `libpthread` and `libdl` live inside libc
since glibc 2.34: the declared list is what keeps an older glibc working, and that was not tried.

Known limits:

- `mid_ecs_world_free(NULL)`, a documented no-op, cannot be shown: a plain handle is never NULL (D22) and `T?` on a
  handle is refused until step 5b.
- Linux only. On another system the script says so and exits 2; the demo's `@link` list is the Linux one.
- Components and queries need byte buffers, struct pointers and out-pointers (slices 2 and 3), so the demo stays at the
  world lifecycle, the entity calls and the change tick.
- The script cannot tell what the engine needs at run time from what rustc names for linking; it checks the list, not the
  engine.

## 20. Verification of step 6

See the Log entry in `docs/LLVM_POC.md` for the numbers. What was **not** verified: the workflow on a runner (x86_64 or
aarch64), the demo on a glibc older than 2.34 or on any system but this Ubuntu one, the engine at any commit but
the one the script ran against, and the real engine crates without the local `is_multiple_of` change on Rust 1.85.

### The first run on a runner (2026-12-07, step 6b)

The owner dispatched the workflow on `a5f27f7` against the engine at `b1a19c1`. On both runners the engine built (the
runner's Rust was 1.100.1; `libmid_ecs.a` was 8.5 MB on x86_64 and 9.0 MB on aarch64, so no local change to the engine is
needed there) and rustc named the same libraries on both, `-lgcc_s -lutil -lrt -lpthread -lm -ldl -lc`, which the demo
declares. Both runs then failed in the script, not in the engine or the compiler: the workflow sets `CARGO_TERM_COLOR=always`,
an escape code followed the last library in rustc's note (`-lc` and then the code), and the script reported the library
"c" as not declared. The sandbox runs had no colour. Step 6b fixes it twice over (the script tells cargo not to colour and
strips escape sequences from the note) and adds the tests that run the script with a fake `cargo` and a fake `ubel`, which
is what was missing: nothing had run the script's parsing against output the way a runner prints it. The linking and the
program were not reached on a runner; they are still unverified there. The run also warned that `actions/checkout@v4` and
`actions/upload-artifact@v4` run on a Node version that is being deprecated; the other workflows use the same versions.

### The second run (2026-12-07, step 6b applied): passed

Run #2, on `516a2b5` with the same engine commit `b1a19c1` and the same runner Rust 1.100.1, passed on x86_64
(`libmid_ecs.a` 8.5 MB) and on aarch64 (9.0 MB), each job in about a minute, with the nine lines of the demo equal on both.
So a Ubel program has called the real `mid-ecs` on two architectures, and a handle (a C pointer held as an integer) has
crossed to C on AArch64, which step 5 had listed as not verified. Still not verified: a glibc older than 2.34, any system
but Ubuntu, the engine on the sandbox's Rust 1.85 without the local `is_multiple_of` change, and the engine demo under
the sanitizers. The two Node deprecation warnings remain.

## 21. Slice 2a-1: `Ptr<T>` in sema (D28; provisional)

The first of three parts of slice 2 (raw buffers of scalars): the type, in sema, with no change to the emitter, which still
refuses it ("generic types" in an extern signature) until 2a-2 (built in chat 14: section 22).

**What the engine needs** (measured on the 77 exports of `mid-ecs/src/ffi.rs`): an out-buffer with a capacity (`uint64_t
*out_buf, size_t cap`), an in-buffer with a length (`const uint8_t *bytes, size_t len`), id arrays (`const uint32_t *ids,
size_t count`), an out-pointer to one scalar (`uint64_t *out_parent`), and C strings in and out. Its buffer functions use the
two-call idiom, a NULL buffer first to learn the count (`mid_ecs_world_children` and the entity listings say so in their
docs), so a pointer has to be able to be NULL.

**Decisions** (D28, the owner, one question at a time, all provisional):

| Question | Chosen | The other options |
|---|---|---|
| How is a C pointer written? | `Ptr<T>`, a type of its own | by the Ubel type (`List<T>` as the data pointer, `string` as a C string); Rust spelling `*mut T` |
| How is one made? | A real sema builtin with methods: `xs.as_ptr()` | by cast only, in the emitter alone; the cast now and the methods later |
| May it be NULL? | Yes, raw C style: any `Ptr<T>` may be NULL (`0 as Ptr<T>`, `p.is_null()`), no traps | a plain pointer never NULL with `Ptr<T>?` nullable (needs the niche, step 5b); no NULL in slice 2 |

**What Ubel had.** No raw pointer. It has safe references `&T` and `&mut T` (with lifetimes), arrays `[N]T`, slices `[]T` and
`InlineList<T>`. Sema accepts them in an extern signature, but the native backend lowers none of them for scalars or lists, a
slice is a pointer and a length (two C parameters for one Ubel parameter, against the one-to-one rule of D14) and none can be
NULL. And sema turned every unresolved generic name into `Unknown`, which unifies with anything, so `Ptr<u8>` was accepted
with no checking at all: `f(5)` where a `Ptr<u8>` was wanted passed.

**What is built, all in core** (five files edited by anchored patch, one new file, plus the tests): `SemaType::Ptr(TypeId)` and
its display; `Ptr<T>` as a builtin name beside `Unique<T>` in `ast_type_to_sema` (exactly one type argument, TYPE-108
otherwise); `List<T>.as_ptr()` giving a `Ptr<T>` (`MethodReturn::PtrOfElem`); `ReceiverKind::Ptr` with `is_null()` giving
`bool`, listed with the other receivers for move analysis; the structural places a wrapper type needs, `unify`, `substitute`
and `zonk`; the arena borrow rules (`can_carry_ref` and `count_ref_lifetime` look through a pointer to its pointee, as for a
list, so a `Ptr<u8>` result is no way for a lent reference to escape and a `Ptr<&T>` is; the second of the two cannot be
observed, because rules R3 and R4 reject a pointer that holds a reference before R2 counts anything, and it is there
because the match is exhaustive); and a plain message from the
interpreter, which has no pointers: "as_ptr gives a raw pointer, which exists only in a native build: use ubel build".

**What it cost, measured** by adding the variant on a scratch clone and letting the compiler list the places: 3 matches that
are exhaustive, 1 more for the method return shape. The compiler finds nothing else, and that is where the danger is:
`unify`, `substitute` and `zonk` have wildcard arms, and without the `unify` arm two `Ptr<u32>` were reported as a mismatch
of `Ptr<u32>` with `Ptr<u32>`. The tests and the mutants (below) are what found those.

**Behaviour** (`crates/rd_parser/tests/ptr_type.rs`, 17 tests): a pointer is a type of its own and `f(5)` is TYPE-101;
`as_ptr` gives a pointer to the element type; two pointers of one type unify and compare, a cast makes or reads one; pointers
to different types do not compare; exactly one type argument (TYPE-108); `is_null` is the only method and gives a `bool`;
only a list has `as_ptr`; a pointer goes in a field, a list, a parameter and a result; a generic function sees the
pointee; the pointee may be found out after the pointer is made, and the types sema records say so (what the emitter
reads); a reference to an arena value may be lent to a function that gives back a plain pointer but not a `Ptr<&T>`, and a
pointer to a lent reference is no place to keep it (rule R4); the method names are registered; the interpreter's message.

**Known limits:**

- `Ptr` is a reserved name, like `Unique`: a user type of that name is shadowed and reported as TYPE-108.
- `xs.len()` is an `int`, so a `usize` extern parameter takes `xs.len() as usize`. That is an old sema rule, not new.
- Sema accepts every `as` cast between a pointer or handle and a number, `bool` or pointer (`p as bool`,
  `p as i64`); the emitter refuses the ones that mean nothing. A pointer or handle to or from any other type
  is `TYPE-159`, except to `string`.
- A pointer does not keep what it points to alive, and `push` on the list may move its storage: a pointer is good until the
  list is next used. A hazard of raw pointers, documented and not checked.
- `as_ptr` is only on `List<T>`. Strings and C strings (2b), reading and writing through a pointer, and pointers to structs
  (slice 3) are not here.
- `List.new()` is refused in `@tier(low)` by sema itself, so pointers into LOW lists cannot be written yet.

## 22. Slice 2a-2: `Ptr<T>` in the emitter (D28, D29; provisional)

The second part of slice 2a: the emitter lowers the pointer type that 2a-1 gave sema. A Ubel program can now hand a list's
storage to C and get an address back, and the same source and C file build at 32 and at 64 bits.

**Decision** (D29, the owner, 2026-12-09, at the end of chat 13, provisional): a `Ptr<T>` may point to a number (every
integer including `usize` and `isize`, `f32`, `f64`), to a `bool`, to another pointer (`Ptr<Ptr<u8>>`, a `char **`) and to a
handle (`Ptr<World>`), and any pointer type may be cast to any other pointer type, C style. A pointee that is a struct, an
enum, a string, a list, an optional or a function type is refused until slice 3.

**Small decisions made while building** (mine, provisional, each one a line to change if the owner wants otherwise):

| Question | Built | Why |
|---|---|---|
| Casts | a pointer converts to and from every integer width (a narrower integer truncates it, a wider one zero-extends it, a signed integer sign-extends on the way in) and to other pointers; a cast between a pointer and `bool` or a float is refused | C style, as for a handle; `!p.is_null()` is the test for NULL, and an address as a float is a bug |
| `Ptr<void>` | refused (`Ptr<u8>` is the byte buffer) | D29 lists no `void`; `void *` is left for a decision of its own |
| `Ptr<T>?` | refused wherever it is written or inferred (`pop` on a list of pointers too) | a pointer may be NULL itself (D28); the boxed optional is not used for pointers, the same rule as for handles |
| Printing a pointer | refused, like a handle (`p as usize` prints the address, `p.is_null()` the test) | an address differs between runs |
| `as_ptr` of an empty list | NULL, for as long as the list never held an element (the array is allocated on the first `push`) | it is what C's NULL-buffer idiom asks for |
| D15 and pointers | `Ptr<int>` in an extern signature is an error, as `int` is: the parser looks through the type arguments of a type | `Ptr<int>` would be a pointer to a 64-bit integer where C's `int *` is 32 bits |

**How it is lowered.**

- A `Ptr<T>` is the same integer as a handle: unsigned, as wide as a pointer (`i64` at 64 bits, `i32` at 32). An extern
  `declare` has it as that integer; on x86-64, 32-bit x86 and AArch64 an integer of pointer width and a pointer travel in the
  same register, which step 6's runs showed for a handle on x86_64 and aarch64. A pointer to a pointer or to a handle is the
  same single integer.
- `xs.as_ptr()` is three instructions: the address of field 2 of the list header (`{ len, cap, data }`), a load, `ptrtoint`.
  The elements sit at their natural width, so a `List<u8>` is a `uint8_t *`, a `List<f64>` a `double *`, a `List<bool>` one
  byte per element holding 0 or 1, a `List<Ptr<u8>>` a `uint8_t **` and a `List<Counter>` an array of handles. The length is
  still `xs.len()`, an `int`, so a C `size_t` takes `xs.len() as usize`.
- `p.is_null()` is `icmp eq 0`. A `Ptr` is never trapped: not as an extern result and not as the value of a cast (the rules
  for a handle are the reverse).
- A cast between pointer types is the same integer and costs no instruction; to an integer it is the usual integer cast.
- Inside the emitter a `Ptr<u8>`, a handle and a `usize` are all the same `Ty::Int`, so every check that has to know a value
  is a pointer reads the sema type of the expression: `is_ptr_type` and `check_ptr_pointee` for a written type,
  `sema_is_ptr` and `sema_ptr_pointee_ok` for a sema type, and one arm each in `ty_of_type`, `ty_of_sema` and
  `check_sema_type`. A distinct emitter type would close the gaps below and touches every `match` on `Ty`: a step of its own.

**What it cost, measured:** 164 added (3 replaced) lines in `emit.rs` in 14 anchored edits (no new `Ty` variant, so no exhaustive
match to find), 7 lines in `parse_decl.rs`, no change to the runtime.

**Behaviour** (`crates/ubel_llvm/tests/ptr_native.rs`, 23 tests: 21 on the IR at both widths and 2 that build and run with C at
64 and 32 bits): the declares at both widths for a pointer, a pointer to a pointer and a pointer to a handle; `as_ptr` as
one `ptrtoint` of the list's array; `is_null` as a comparison with zero and no `ubel_panic` anywhere near a pointer; a cast
to a pointer untrapped where a cast to a handle is trapped; a cast between pointer types with no `trunc`, `zext` or `sext`;
the integer casts at both widths, one instruction each; a pointer in a field, a list, a parameter, a result and `==`; an
element type found later (`let xs = List.new()`, `let p = xs.as_ptr()`, `xs.push(5 as u8)`) and a list of pointers whose
element type only sema knows; every list of numbers or `bool` having `as_ptr`; a pointer in a LOW function; `Ptr<int>` fine
outside an extern signature and refused inside one (four spellings); and what stays refused, each by its own words: a
pointer to a string, a struct, an enum or a list, to `void` and to `short`, `as_ptr` on a list of strings, structs, enums or
lists, printing a pointer (directly, interpolated, built into a string, a list of pointers), an optional pointer (a
parameter, a `let` annotation, a struct field, `pop`), and a cast between a pointer and `bool` or a float (four forms). The
two that run build one C file and check that C sees NULL for an empty list and for `0 as Ptr<u32>`, fills a list and reads
it back, and takes the count-or-fill call with NULL first.

**Examples** (`crates/ubel_llvm/examples/`): `ffi_06_buffers.ubl` and `.c` (19 lines of output, built at -O0, -O2 and under
ASan and UBSan, at 64 and 32 bits by `run_equiv.sh`, and by `ubel build` in `run_ubel_build.sh`): an in-buffer of bytes
and of `f64`, an out-buffer with a capacity and its "too small" result, the two-call idiom (NULL first, then a buffer of the
size C gave), the NULL pointer of an empty list, a scalar out-pointer made from a one-element list and NULL where it is not
wanted, a `Ptr<Ptr<u8>>` that C fills with addresses inside another buffer, the bytes of a `u32` through a cast from
`Ptr<u32>` to `Ptr<u8>`, and a `Ptr<Box>` over a `List<Box>` of handles. Three more refusals, `u_ptr_struct.ubl`,
`u_ptr_print.ubl` and `u_ptr_optional.ubl`, each valid for sema and refused with the words on its `// expect-refusal:` line.

**Known limits** (documented, not fixed):

- **A pointer does not keep anything alive, and a `push` that grows the list moves the array.** The old array is left to the
  collector, so a pointer taken before such a `push` dangles. The array of a list that is no longer reachable is freed
  too. A hazard of raw pointers, as in C, and not checked.
- **The checks that read the sema type miss the two places where sema gives no type** (the same gap as for handles): a
  pointer read from a field through a `&Struct` parameter, or from a struct inside `with arena`. Probed in the sandbox:
  `println(s.p)` there is not refused and prints the address as an unsigned number, and `s.p as double` converts the
  address to a float. `p as bool` is refused in that place anyway, by the older rule that the emitter has no conversion to
  `bool`. Nothing unsafe happens; the program prints or computes a meaningless number.
- A pointer to a struct, a string or a list, reading and writing through a pointer (a dereference), and C strings (2b) are
  not here; `Ptr<void>` is refused; there is no `Ptr<T>?`.
- `List.new()` is refused in `@tier(low)` by sema itself, so pointers into LOW lists cannot be written yet; a LOW function can
  take a pointer parameter (tested).
- Only Linux, x86-64 and 32-bit x86 (`-m32`) were run; AArch64 is covered by the engine workflow for handles, not yet for
  pointers.

The Log entry in `docs/LLVM_POC.md` has the numbers and what was not verified.

## 23. The engine demo grows pointers (slice 2a-2, second delivery; provisional)

The step 6 demo now uses `Ptr<T>` against the real engine's hierarchy API (`crates/mid-ecs/src/ffi.rs`): three more externs
and seven more lines of output, no change to the compiler.

| Engine call | In Ubel | What the demo shows |
|---|---|---|
| `mid_ecs_world_set_parent(world, child: u64, parent: u64) -> i32` | plain integers | `0` (`Ok`) three times: a parent and three children, added in order |
| `mid_ecs_world_children(world, parent: u64, out_buf: *mut u64, out_buf_capacity: usize) -> i32` | `Ptr<u64>` and `usize` | the two-call idiom: `0 as Ptr<u64>` with capacity 0 returns the count, 3; then a `List<u64>` of three zeros, `ids.as_ptr()` and `ids.len() as usize`, returns 3 and fills it in the order the children were added; a capacity of 2 returns -5 (`BufferTooSmall`) and writes nothing |
| `mid_ecs_world_parent(world, child: u64, out_parent: *mut u64) -> i32` | `Ptr<u64>` | a one-element `List<u64>` as the out-pointer: `0` and the parent's id; for the parent itself, which has none, -4 (`NotFound`) and the out-pointer left alone |

Entity numbers are still never printed: the demo compares them (`ids[0] == k1`) and prints the booleans.

**Measured.** In the sandbox, against the engine at `59adc3d` (a scratch copy with the two `is_multiple_of` uses replaced for
Rust 1.85, x86-64, `libmid_ecs.a` 15.8 MB): the first run of the grown demo printed exactly its 16 expected lines, which I
had written from reading `ffi.rs` and `hierarchy.rs` before running it (the order of the children, -5 and -4 are the
engine's documented values). Twelve mutants of the demo, each run through `run_engine_demo.sh` against that real engine
(a capacity of 3 instead of 2, a real buffer with capacity 0, a wrong order check, `set_parent` with its arguments swapped,
the out-pointer pointing at the wrong list, a capacity of 1, a buffer that was never filled so its pointer is NULL, the
wrong child asked for its parent, the wrong id compared, a buffer one too small, the wrong third child, the despawned
entity as a child): all twelve were caught, every one by "output differs". Six mutants of the demo's declarations against
`engine_demo.rs` (the capacity as `u64`, the buffer as a plain `u64`, one extra pointer taken, an expected line removed,
the out-pointer as `Ptr<u32>`, an entity as `u32`): all six caught. `engine_demo.rs` has 17 tests, two new: the declares of
`children` and `parent` at both widths (a buffer is an integer of the pointer width and a capacity a `size_t`, so at 32 bits
`children` is `(i32, i64, i32, i32)`), and that the demo takes exactly four array addresses, passes `0 as Ptr<u64>` without a
trap and checks only the world for NULL.

The script passed again on a fresh clone with the tarball applied by the real applier, after the sandbox restarted and the
engine was built from scratch with the sandbox's `CARGO_PROFILE_RELEASE_LTO=false` override: the library is then 55.7 MB
instead of 15.8 MB, and the demo printed the same 16 lines.

**Not verified.** The workflow `ubel-engine-demo.yml` on the runners (x86_64 and aarch64): the owner runs it. The demo at 32 bits
against a real engine: only its declares are pinned at 32 bits, and a 32-bit `libmid_ecs.a` was not built.

## 24. Slice 2b-1: the `c"..."` literal (D30; provisional)

The owner asked "how does Rust handle it" before choosing, so the first thing here is what Rust does, checked with the
sandbox's rustc 1.85 on 2026-12-10, and what each piece becomes in Ubel.

| Rust | What it does | In Ubel |
|---|---|---|
| `str`, `String` | not NUL-terminated: `"hi"` is the two bytes `[104, 105]` | the same: a Ubel string is `[len][bytes]` |
| `CString::new(s)` | an explicit owned copy plus a NUL; an error if the text has a NUL inside (it names the position) | slice 2b-2, `s.to_cstr()`; a NUL inside is meant to trap (details open) |
| `c"hello"` (Rust 1.77+, edition 2021+) | a static NUL-terminated `&CStr`: no copy, no allocation; `strlen` of it is 5 | **this slice**: `c"hello"` is a `Ptr<u8>` |
| `CStr::from_ptr(p)`, `.to_str()` | scans for the NUL, then checks UTF-8 (an error for bad bytes) | open, 2b-2 (reading a C string back) |
| `CString::new("temp").unwrap().as_ptr()` | the pointer dangles when the temporary is dropped; rustc warns | the same hazard for a copy, see below |

**Decision** (D30, the owner, 2026-12-10, provisional): C strings go Rust's way. A `c"..."` literal first (this slice) and an
explicit copy, `s.to_cstr()`, after (2b-2). Not chosen: making every Ubel string NUL-terminated (option A). Rust cannot do
that because a `&str` can be a slice into the middle of another string, which has no room for a NUL; Ubel's trim and substring
copy, so it was possible here (one byte per string, a write at about six creation points: the concatenation and
interpolation sites, the runtime's `new_string` and the literals), but it silently truncates a string with a NUL inside where
Rust reports it, and it moves the runtime layout under the whole equivalence suite.

**What a literal is.** A static, NUL-terminated `Ptr<u8>`, written `c"hello"`. It is a constant, so nothing is allocated and
it is as good in a LOW function as anywhere. It has the escapes of a plain string, holds text that is not ASCII as its UTF-8
bytes, may span lines, and cannot hold a NUL: the one at its end is the only one. `c` stays an ordinary name everywhere else
(`let c = 3`, `abc"x"`, `c "x"`).

**Small decisions made while building** (mine, provisional, each one a line to change if the owner wants otherwise):

| Question | Built | Why |
|---|---|---|
| The type of a literal | `Ptr<u8>`, not a type of its own | D28 and D29 made pointers raw, C style, and a `char *` parameter is already written `Ptr<u8>` (`ffi_06_buffers`); a `CStr` type would be a new type in sema and in extern signatures |
| Escapes | the five of a plain string (newline, tab, carriage return, backslash and double quote); any other escape is an error (LEX-005), the NUL escape included, and so is a NUL byte in the source | a C string cannot hold a NUL (Rust refuses it too); a plain string keeps an escape it does not know, where here it is almost certainly a mistake |
| A bad literal | one error: the scanner reads on to the closing quote before it reports the first fault | the lexer used to go on inside the literal and report two more errors for the stray characters |
| `ubel run` | the interpreter panics when it evaluates a literal: "a c-string literal is a raw pointer, which exists only in a native build: use ubel build" | it has no pointers, as for `as_ptr`; an extern program is refused by `ubel run` anyway |
| Two equal literals | each is its own constant; they may or may not share an address (LLVM may merge `unnamed_addr` constants) | as in C |
| Writing through one | undefined: the text is in read-only memory | as in C |

**How it is built.** `c"` is a two-character trigger in the logos lexer (`CStringStart`, like `@"` and `$"`); a new file,
`crates/core/src/lexer/cstring_parser.rs` (106 lines), reads the rest and gives a `CStringLit` token. The scanner is a
file of its own because the patch format cannot carry a backslash, and the regex a logos token needs has several. The AST
has `Literal::CStr`, the parser an arm and an entry in `can_start_expr` (without it `return c"x"` reads as a bare `return`
and a dead expression), sema gives it `Ptr<u8>`, and the emitter one private constant of the bytes and a NUL
(`@.cstr.N = private unnamed_addr constant [len+1 x i8]`) with the value `ptrtoint (ptr @.cstr.N to iNN)`, an integer as wide
as a pointer like every pointer (slice 2a-2).

**What it cost, measured:** 12 anchored edits in 9 files (the `Literal` enum, `token.rs` twice, `logos_lexer.rs` twice, the
lexer's `mod.rs`, `parse_expr.rs`, `parser.rs`, `type_infer.rs`, the interpreter's `expr.rs` and `emit.rs` twice) and one new
file; the compiler found no exhaustive match that the new variants missed.

**Behaviour.** `crates/rd_parser/tests/cstring_literal.rs`, 12 tests: one token with the text and no NUL, the escapes, UTF-8
and several lines (with the line count going on), `c` still a name, the three ways to write one wrongly (each one error),
a NUL byte in the source, `return`, an argument, a field and a list element, the type `Ptr<u8>` and nothing else, a plain
string not being one, what a pointer has (`==`, `is_null`, casts), and the interpreter's message.
`crates/ubel_llvm/tests/cstring_native.rs`, 13 tests: the constant of the text and a NUL (also the empty one and
the escapes and UTF-8 bytes C reads), every literal its own constant, the address as an integer of the pointer width at
both widths, never NULL and never trapped, a LOW function that allocates nothing, the same in every tier, the refusals
(printing, a cast to `bool` or a float, the wrong pointer type), and two build-and-run tests with a C `strlen` at 64 and 32
bits. The example `ffi_07_cstrings` (15 lines, built at -O0, -O2 and under ASan and UBSan at both widths) calls a C
registry the way the engine's name lookups are called, a literal in and an index out (-1 unknown, -2 NULL), from a LOW
function too, then gets a name back through a `List<u8>` buffer with the two-call idiom and a too-small capacity, and has C
read that buffer again as a C string. `u_cstr_print.ubl` is the refusal of printing one.

**Not here, and open for 2b-2** (design questions first): `s.to_cstr()`, a NUL-terminated copy of a string made at run time,
which needs an allocation story (the GC for HIGH, an arena for MID, nothing for LOW) and what a NUL inside does; reading a C
string back into a Ubel string (Rust scans for the NUL and checks UTF-8); and whether the collector keeps an object alive
for a pointer into the middle of it, which a copy returned as `Ptr<u8>` would be (the bytes start 8 bytes after the
object's header): that has to be tested before the copy is designed.

**Known limits** (documented, not fixed): the formatter, the LSP and the editor grammars do not know `c"`, and `docs/ubel.ebnf`
is not updated; a `c"..."` inside an interpolation hole or as a `match` pattern was not tried; AArch64 was not run.

The Log entry in `docs/LLVM_POC.md` has the numbers and what was not verified.



## 25. D31: FFI is LOW only (decided 2026-12-11; built in chat 15, steps 1 to 3; provisional)

Decided by the owner in chat 15, one question at a time. (1) Asked where the `s.to_cstr()` copy of 2b-2 should live, the owner answered that everything FFI should be LOW, and that the work has to switch to the core LLVM backend, because LOW cannot handle strings (it refuses strings, lists, structs and the closures that allocate; HIGH and MID handle strings as before): 2b-2 waits for the LOW design (docs/LLVM_ROADMAP.md, B3). (2) "LOW only" is the strict reading: an extern call and a value of type `Ptr<T>` may appear only inside a `@tier(low)` function, not D18 as built (an extern is an implicit LOW function that every tier may call). (3) An `extern type` handle is a plain value in any tier; only the calls and the pointers are LOW-only. (4) The rule is enforced in sema, as a TIER error seen by `ubel check` and the editor, next to the unsafe rule (TIER-018), not only in the emitter.

The rule, exactly (my small decisions, for the owner to overrule): (a) any mention of an `extern fn` outside a LOW function is an error, a `safe extern fn` and a mention as a value included; (b) any expression of type `Ptr<T>` outside a LOW function is an error (a `c"..."` literal, `as_ptr()`, a cast to a pointer, a field or an element of pointer type); (c) a function that is not LOW and names `Ptr` in its signature is an error; (d) a type that only contains a pointer (`List<Ptr<u8>>`, a struct with a pointer field) may be written anywhere, since it cannot be filled outside LOW; (e) a closure has the tier of the function it is written in, as before.

Built in chat 15 (step 1, passing with and without the rule): the eight native test files, the examples `ffi_01` to `ffi_07` and six `u_` refusals, and the engine demo call C through small `@tier(low)` functions. Step 2 (chat 15, second delivery): the 28 front-end tests in `crates/rd_parser/tests` pass with and without the rule. Step 3 (the same delivery): the rule, TIER-019 (`ExternCallOutsideLow`) and TIER-020 (`PtrOutsideLow`) in `tier_check.rs`, with an `is_extern` flag on `DefKind::Function`; a pointer outside LOW is reported once per function; the signature check covers free functions only; 19 tests in `crates/rd_parser/tests/low_only.rs`. After them comes the LOW design, one question at a time, before 2b-2. The measurements (what the collector does with a pointer, 91 of 2205 tests failing under a prototype of the rule), the coverage that waits for LOW to allocate and the answer on Rust's c-string literals are in docs/FFI_LOW_ONLY.md.


