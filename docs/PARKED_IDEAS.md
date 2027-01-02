# Ubel Stratum: Parked Ideas

Ideas and external references noted during a session for possible
future use. Nothing here is scheduled or committed; each entry needs
its own scoping and design discussion before any implementation
starts, same as every other design-bearing item this project has
handled.

## Jai language guide

A community-written guide to Jonathan Blow's Jai language was reviewed
for relevance. The guide itself carries a disclaimer that Blow has said
it doesn't describe Jai or his intentions well; treat specifics in it
as plausible direction, not spec.

The biggest philosophical divergence: Jai has no references and no
borrow checking at all. "References" is explicitly on its own "Not
Planned" list, replaced by raw pointers plus programmer discipline.
That is the one area where Ubel Stratum is deliberately doing something
Jai's own philosophy argues against, so it is not a template for the
LOW-tier reference/borrow-checking work.

Specific ideas that looked worth keeping in mind, each a separate,
later feature area, not folded into current work:
- `!`-marked owned struct fields, auto-cascade-delete when the owner
  is deleted. A different mechanism from `Unique<T>` (field marker vs
  wrapper type) but conceptually adjacent; possibly relevant to the
  edge-struct arena-lifetime story, since it is the same "does this
  field's lifetime ride along with its owner" question.
- A `#no_abc`-style bounds-check escape hatch (disable bounds checking
  for a block or statement). A concrete, proven pattern for LOW-tier
  performance control.
- `#run`, arbitrary compile-time code execution, baking computed data
  directly into the binary. Large, separate feature area.
- Automatic SoA/AoS struct-of-arrays transformation. Also large and
  separate; a real data-oriented-design feature with no current Ubel
  Stratum equivalent.

## mid-arena (Mid-D-Man/mid-engine, crates/mid-arena)

A real, benchmarked, well-tested arena/slot-allocator crate the person
built in the mid-engine repo, not for mid-engine's own use, explicitly
meant as a candidate for Ubel Stratum.

Current state, checked directly before writing any of this down:
`interpreter/mod.rs`'s own module doc says MID-tier `with arena(...)`
blocks are marker scopes only today; values still use `Rc` in the
tree-walker. Real bump-allocation is documented as landing with the
LLVM backend, not before. So there is no real arena backend running
anywhere yet for either idea below to plug into.

mid-arena has four types, which map onto two already-separate Ubel
Stratum constructs rather than being four flavors of one thing:
- `BumpArena<T>`: single-typed, chunk-linked, classic bump allocation.
  Matches `with arena(N) { ... }`'s own documented semantics: bump
  style, scoped to the block, freed together.
- `SlotArena<T>` / `CompactSlotArena<T>` / `UncheckedSlotArena<T>`:
  generational (or, for `Unchecked`, raw-index, no ABA protection)
  individually insertable/removable slot storage. Matches `Pool<T>`,
  which already exists as its own separate Ubel Stratum construct.

Real snag to solve before "which type": `BumpArena<T>`'s own public API
(`alloc(&self, value: T) -> &mut T`) is single-typed, one `T` per
instance, confirmed by reading the source directly. A real `with
arena(N) { ... }` block allocates a mix of types in practice (lists,
dicts, structs), so one `BumpArena<T>` cannot back a whole block as is;
needs either multiple typed arenas composed per block, or something
closer to `bumpalo`'s own mixed-type `Bump`, before this is a drop-in
backend.

If a type-selection parameter is ever added, it more plausibly belongs
on `Pool<T>` (picking which of the three slot-arena types backs it,
genuinely interchangeable at that call site) than on `with arena`
(which already has its own answer, `BumpArena`, and where "type" would
collide with the with-arena/`Pool<T>` split that already exists).

mid-arena is unpublished (version 0.1.0, no external dependencies in
its default build). Its own dev-dependencies (criterion) need a newer
toolchain than this project's rustc 1.75 floor for mid-arena's own
tests/benches; that is about building mid-arena's own test suite, not
about using it as a plain dependency.

## Traits / interface system

> **The traits design lives in `docs/TRAITS_DESIGN.md`**, with the options as
> presented, the decisions made on 2026-10-03, the slice plan and its
> progress. This section keeps the reference-language survey and the
> evaluation of the outside synthesis that fed that session.

Raised as "did we ever actually discuss traits?" — checked the real
answer against the source rather than guess. Short version: **no, not
as a design decision.** What exists is parser/AST/name-resolution
scaffolding that was clearly built alongside some other declaration work
(struct/enum/generics, most likely — `TraitDecl`/`ImplBlock` sit right
next to those in `parse_decl.rs`), never the subject of its own design
session, never fixture-tested, and not wired to anything functional:

- `trait`/`impl X for Y` parse — `TraitDecl`, default methods,
  required-signature methods, all real AST nodes.
- Name resolution and type inference walk into trait bodies and collect
  method signatures.
- **Plain (non-trait) `extend`/`impl` dispatch is fixed** — was the
  entry directly below this one before that session's own follow-up
  fixed it, so keeping the original finding on record rather than
  deleting it: `resolve_impl` (`name_resolution.rs`) said so in its own
  comment (*"impl blocks don't introduce a name... we record method
  definitions without a specific parent DefId"*), confirmed directly for
  both `extend Foo { }` and plain inherent `impl Foo { }` (no trait, no
  `for` clause), both instance (`self`) and static/associated (no
  `self`) methods — none of the four combinations linked their methods
  to the target struct's `struct_methods` (sema, `type_infer.rs`) or
  `method_table` (interpreter, `eval/mod.rs`) entry at all; the actual
  `resolve_receiver` comment cited below was accurate about why, just
  not the only place the linkage was missing. Fixed by
  `register_extend_impl_methods`/`register_extend_or_impl_methods` (one
  new pass each, sema and interpreter, run once after every struct's own
  entry already exists so `extend`/`impl` blocks work regardless of
  which side of the `struct` they appear on in the file) plus
  `infer_extend_impl_bodies`, the `current_struct_type` fix below.
  **Trait `impl`s (`impl X for Y`) are deliberately still excluded from
  both dispatch tables** — registering a trait impl's methods into
  ordinary dispatch would let `v.method()` resolve to one whose trait
  requirement was never actually checked, since traits themselves are
  still exactly as unbuilt as the rest of this section describes.
  4 new fixtures (`ok_extend_impl_dispatch_isolated`/`_combined`,
  `err_extend_self_type_mismatch`, `err_extend_unknown_method`).
- **`self`'s type inside an `extend`/`impl` method body is also fixed** —
  previously always `Unknown` (`current_struct_type` was only ever set
  for methods declared directly inside a `struct { }` block,
  `infer_struct_bodies`; nothing set it for `extend`/`impl`, and
  `seed_param` explicitly does nothing for `self` params, see that
  function's own former `TODO`), so `self.x + "not a number"` inside an
  `extend` method passed sema with zero diagnostic before this. Applies
  to *every* `impl`, trait or inherent — a trait impl method body still
  deserves correct `self` typing even though it isn't dispatchable yet.
  1 new fixture (`err_extend_self_type_mismatch`).
- The `TYPE-115` "self-derived format spec" bug immediately below
  **turned out to be the exact same root cause as the `self`-typing gap
  just above, confirmed by retesting rather than assumed** — fixed as a
  side effect of `current_struct_type` now being set correctly, not a
  separate change. 1 new fixture
  (`ok_extend_self_format_spec_isolated`) pins the retest down.
- Method dispatch through `Unique<T>`/`Shared<T>`/`SyncShared<T>` for
  **user-defined** struct methods: **fixed**. `resolve_receiver`
  (`builtins/instance/`) is still narrowly scoped to the builtin kinds
  and returns `None` for a user struct, so the struct-instance-method
  branch in `type_infer.rs` now peels one ownership wrapper itself
  before its `SemaType::Named` check (sema only; `eval_method_call`
  already peeled all three for every receiver). 4 new fixtures
  (`ok_struct_ownership_dispatch_isolated`/`_combined`,
  `err_struct_ownership_dispatch_unknown_method`/`_arg_mismatch`).
- Found while fixing the above, since **fixed**: `move_facts.rs`'s
  by-name exemption (a builtin instance method call does not count as
  a move of its receiver) now also covers every user-declared instance
  method name in the program (`user_method_names`, threaded in through
  `collect_with` and `move_check::check_function_with`). Still by name,
  not by type, so a same-named consuming method on an unrelated type
  under-reports; it never rejects a safe program. 4 fixtures
  (`ok_unique_user_method_calls_isolated`/`_combined`,
  `err_unique_user_method_after_move`/`_after_move_into_call`).
- A related, likely-same-root-cause bug, found alongside this — now
  fixed, kept here for the record: a value
  that traces back to `self` (directly, or via `let x = self.field`)
  failed `TYPE-115 InvalidFormatSpec` on `on_type: "<unknown>"` for
  *any* format spec (`{self.id:03}`) *inside an impl-block method
  body*, even though `self.field` resolved fine for ordinary use
  (`self.id * 2` type-checked and ran correctly) — so `self`'s own type
  wasn't actually unresolved in general, only the interpolation-hole
  walk's own, separate type lookup failed for it. Extracting to a local
  first did **not** fix it either (confirmed by testing the exact "fix,"
  not assumed from the pattern that worked for a plain, non-`self`-derived
  local) — `let node_id = self.id; println($"{node_id:03}")` failed
  identically, while the same extraction on a struct field accessed
  *outside* an impl block (`n.id` in `main()`, no `self` involved)
  worked fine.
- `GENERICS_RULES.md` confirms trait bounds on generics (`T: Comparable`)
  are parsed, stored, never enforced.
- Trait dispatch itself (`impl X for Y`, `dyn Trait`, bound enforcement)
  has zero fixtures and is still exactly as undesigned as this section
  originally found — the two fixes above close the *mechanism* gap that
  would otherwise have blocked trait dispatch too, not trait dispatch
  itself.
- One thing that *does* work, confirmed fresh (a separate conversation
  proposed the test but the transcript never showed whether it passed):
  generic enum payload matching — `enum Option<T> { Some(T), None }` /
  `enum Result<T, E> { Ok(T), Err(E) }`, constructed via
  `Result.Ok(val)`/`Option.Some(idx)` and destructured via
  `match r { Result.Ok(val) => ..., Result.Err(msg) => ... }` — runs
  correctly end to end, full pipeline. Unrelated to the impl-block gap
  above (enum variant construction/matching, not `impl`-block method
  dispatch), and not something to re-verify again later as if it were
  still open.

### Reference-language survey

Asked which of the languages already in the mix (Rust, Go, C#, plus Zig
and Odin as the two that get cited for the "hand-rolled, low-machinery"
side of Ubel Stratum's own taste) have something trait-like, in case
there's real prior art worth taking from rather than defaulting to
Rust's own trait design:

- **Rust** — the obvious starting point, and largely what the existing
  scaffolding already gestures at. Nominal (must be declared, not
  inferred structurally), static dispatch by default via monomorphization
  (`impl Trait` / generic bounds), dynamic dispatch opt-in via `dyn
  Trait` (a real vtable, needs a pointer wrapper — `Box`/`&`/`Rc`).
  Associated types, supertraits, blanket impls, an orphan rule (can't
  impl a foreign trait for a foreign type). Rust's own biggest ergonomics
  complaint, and the one a second conversation explored ways to route
  around: `impl<T: TraitA> TraitB for T` blanket-impl boilerplate to give
  a trait a default based on another trait.
- **Go** — structural, not nominal. A type satisfies an interface just by
  having the right methods, no `impl` declaration anywhere, checked at
  the call site not the declaration site. Interfaces can embed other
  interfaces. `any` (`interface{}`) is the universal empty interface.
  Genuinely different philosophy from Rust's explicit-opt-in model, not
  just sugar over the same thing — worth naming as a real fork in the
  road, not just "the other mainstream option."
- **C#** — nominal like Rust (`class Foo : IBar`), but with default
  interface methods (C# 8+, closer to Swift's protocol extensions than
  Rust's blanket impls) and *explicit interface implementation* — `void
  IRenderable.Draw()` — for resolving a name collision when a type
  implements two interfaces that both declare `Draw()`, disambiguated
  right at the implementation, not at every call site. A second
  conversation independently proposed the same mechanic for Ubel
  (`fn Renderable.draw(self)` / `fn UIElement.draw(self)`) without
  knowing it's a direct lift from real C# syntax — it is, and it is a
  genuinely clean answer to that specific collision, not an invented one.
- **Zig** — deliberately has *no* trait/interface keyword. Static
  duck-typing via `anytype` params resolved at comptime (`fn
  update(entity: anytype) { entity.tick(); }`, fails at the specific
  call site inside the generic instantiation if the method's missing,
  not up front). Dynamic dispatch, when genuinely needed, is hand-rolled:
  a type-erased data pointer (`*anyopaque`) plus a struct of function
  pointers — `std.mem.Allocator` is exactly this pattern, not a language
  feature.
- **Odin** — also no interface keyword. Leans on an *implicit context*
  parameter instead (every function gets a hidden `context` struct
  carrying the active allocator/logger; swap behavior by reassigning
  `context.allocator` in a block, not by threading a trait object down
  every call), plus explicit union types + type switches, plus
  parametric (generic) procedures where duck-typing fits.

Zig and Odin's shared answer — "no dedicated feature, hand-roll a vtable
struct or thread it through context when you actually need one" — is
philosophically the closest fit to how this project already treats
LALRPOP, SMT solvers, and other heavy machinery: avoid the feature until
a concrete need proves it's worth the weight. Worth naming as a real
option, not dismissing it just because Rust/C# are the more familiar
starting points — "should Ubel have `trait` at all, or should the
answer be a documented duck-typing + hand-rolled-vtable *pattern*
instead, the way `Pool<T>`/`with arena` are patterns rather than
compiler magic" is a legitimate first question for whatever design
session this becomes, not a foregone conclusion.

### A second conversation's synthesis — evaluated, not adopted wholesale

A separate chat (outside this one, no direct codebase access) explored
a synthesis worth recording, since parts of it hold up under checking
against the real source and parts don't:

- **Required fields in a trait** (Scala's `trait Spatial { val pos:
  Vec2 }` — no getter/setter boilerplate, the field itself is the
  contract). Plausible on its face; not checked against how Ubel
  Stratum's own struct field storage/layout actually works, so still
  genuinely open, not verified either way.
- **C#-style explicit interface implementation** for name collisions —
  see above, this one's a real, proven mechanic, not just plausible.
- **Tier-gated trait methods** (`@tier(mid) fn tick(mut self)` inside a
  trait, enforced on every implementor) — checked this one directly:
  `tier_check.rs`'s `check_expr` already does real cross-tier call
  validation (`check_callee_tier`, the machinery behind the cross-tier call rule) as its core job today. Extending that
  to validate a trait method's body against its own declared tier is a
  natural extension of a pattern that already exists, not a stretch —
  the most concretely buildable piece of the whole proposal.
- **`Shared<dyn Trait>` for HIGH-tier dynamic dispatch, `FfiSpan<dyn
  Trait>` for MID/LOW** — `Shared<T>` is real. `FfiSpan` is also a real,
  named concept, but checked directly against `DATASTRUCTURES.md`:
  *`FfiSpan`'s own architecture is still listed as genuinely open* —
  own type vs. validated construction, not yet decided. Building
  dyn-trait dispatch semantics on a construct that isn't itself settled
  is premature; this part of the proposal is speculative, not
  ready-to-build, however clean it sounds. Slice S6 settled the written form instead: `dyn Trait` is written bare in every tier and the wrapper comes from where the value is built (`docs/TRAITS_DESIGN.md`, "What S6 settled"); `FfiSpan<dyn Trait>` stays parked.
- **C++20-concept-style lightweight bound predicates** (`where T:
  Moveable and not HighTierOnly`) — not checked against anything, pure
  syntax suggestion, no current Ubel Stratum equivalent to compare
  against either way.

None of this is a design decision — it's material for whatever session
actually scopes traits, flagged so the good parts (explicit
implementation, tier-gating) don't have to be re-derived from scratch,
and the shakier parts (required fields, `FfiSpan<dyn Trait>`) don't get
assumed settled just because they were written down confidently
somewhere.

## Vale generational references — pre-checking as a future `Pool<T>` optimization

Read directly (not secondhand) against `Pool<T>`/`Handle<T>`'s actual
implementation (`pool_methods.rs`, `MEMORY_MODEL.md` §10):
[Vale's Memory Safety Strategy: Generational References and Regions](https://verdagon.dev/blog/generational-references).
Full comparison now lives in `MEMORY_MODEL.md` §10 itself (the
generation-tables structural match, and the `wrapping_add` overflow
decision) since it's a finding about already-shipped code, not a parked
idea. One piece of the article is genuinely a *future* idea, not a
finding about today's code, so it's parked here instead:

Vale's "pre-checking" optimization — when the compiler can prove data
won't change for a scope (their `pure`/regions), it validates a
generational reference once up front instead of on every access within
that scope, turning N runtime checks into 1. `Handle<T>.get()` has no
equivalent today; it checks on every single call, always. This is a
real, concrete optimization angle for a hot loop that calls `.get()` on
the same handle repeatedly — the entity-allocator use case
`MEMORY_MODEL.md` §12 Open Decision #4 already flags as the reason to
get `Pool<T>` right for Mid Engine. Not worth building until profiling
of an actual entity-allocator workload says it's worth it; noted here so
it isn't rediscovered from scratch later.

## External test findings — verified against source, not taken on faith

A separate conversation ran its own test scripts against (it claimed) this
compiler and reported several findings. Re-ran the testable ones directly
against real source before recording anything — about half held up exactly
as described, and about half were wrong or actively introduced APIs that
don't exist here:

**Held up, confirmed real:**
- **Sized integer literals never coerce — half of this is now shipped, half
  is still open.** `u8`/`u16`/`u32`/`u64` (and the signed/`isize`/`usize`
  equivalents) are real `TypeKind` variants, not something the other
  conversation invented, and now have real runtime backing to match:
  `interpreter::value::Value` gained dedicated `I8`/`I16`/`I32`/`U8`/`U16`/
  `U32`/`UInt(u64)` variants (only `Uint`/`Ulong` — 64-bit-and-below-vs-
  above-`i64::MAX` — actually need a variant of their own; `Int`/`Long`/
  `I64`/`Isize` all share the existing `Value::Int(i64)`, being the same
  64-bit-signed width already), `eval_cast` truncates/wraps correctly for
  every one of them instead of the no-op pass-through it used to be, and
  `eval_binop` got real wrapping arithmetic (`wrapping_add`/`_sub`/`_mul`/
  `_div`/`_rem`, not the `f64`-promotion path the plain `Int`/`Float`/
  `Double` numeric ops still use, which cannot represent `u64`'s full
  range at all). This also closed a real, separate, pre-existing crash:
  negating `i64::MIN` (reachable via a suffixed literal, see below) used
  plain `-n` and panicked on overflow in a debug build; now `wrapping_neg`
  throughout, matching what `docs/PRINT_FORMAT_RULES.md` §4 already
  documented `Int` as (two's complement) but `-n` didn't actually give.
  One of the two disambiguation options this entry originally proposed —
  **a literal suffix (`10u32`)** — is what got built (`docs/ubel.ebnf`'s
  new `IntSuffix` production; `TYPE-120` rejects a suffixed literal whose
  value doesn't fit, matching Rust's own "literal out of range" compile
  error rather than silently wrapping; an unsuffixed literal past
  `i64::MAX` auto-promotes to an implicit `u64` suffix, since there's no
  other way such a value could exist as a literal at all — this is also
  what raised the lexer's overflow ceiling from `i64::MAX` to the full
  `u64::MAX`). What's still genuinely open, unchanged from before: a
  **bare, unsuffixed** literal assigned directly to an already-sized-typed
  field or `let` (`active_streams: u32 = 10`, no suffix) is still a real
  `TYPE-101` — `infer_literal` still hard-codes an unsuffixed literal to
  plain `SemaType::Int` with no contextual/deferred typing, so the other
  disambiguation option this entry originally raised (Rust-style
  context-driven literal inference) remains fully undecided and unbuilt.
  Also newly found while building the suffix work, not part of the
  original external-conversation claims: `byte` (C#) currently maps to
  *signed* `I8`, not unsigned `U8` — backwards from C#'s own convention —
  and `sbyte` isn't recognized at all (confirmed by grep, zero references
  anywhere in the codebase); left as-is on explicit request this session,
  revisit if C#-parity on this specific keyword ever actually matters.
  Range *patterns* (`0u8..200u8 => ...`) over a sized-int value also
  aren't wired up yet — `PatternKind::Range`'s match arm is still gated to
  `Value::Int`/`Value::Char` only — single-value literal patterns
  (`5u8 => ...`) work correctly via `match_literal`, only ranges don't.
- **Nested generic closing (`List<List<int>>`) fails to parse.** Confirmed
  directly: `RightShift` (`>>`) is lexed as one token, and the type-expr
  parser wants a lone `Greater` to close a generic, so
  `UnexpectedToken { found: RightShift, expected: ["Greater"] }` fires on
  the second-level close. `List<List<int> >` (space between the two `>`)
  parses and runs fine — confirmed too, not just repeated from the other
  conversation's claim. `PARSER_RULES.md` §5.1 already covers the `<`
  open-vs-less-than ambiguity with speculative parsing; this is the
  matching close-side gap, not yet handled the same way.

**Also confirmed, not new, but worth having in one place:** the
"impl-block methods don't dispatch" gap from the Traits section above
(now fixed — see that section) was the same root cause a separate part
of this batch hit too (framed there as two different, unrelated-sounding
errors — `TYPE-103`/`TYPE-104` on one test, then a distinct "isn't wired
up" claim on another). Struct-shaped
enum variants (`enum E { V { a: int, b: int } }`, constructed
`E.V { a = 1, b = 2 }`, destructured `E.V { a, b } => ...` in a `match`)
work correctly end to end when the field types actually match — confirmed
directly rather than assumed from the parts of that batch that *did* use
matching types.

**Did not hold up — don't carry these forward:**
- `printf` doesn't exist anywhere in this codebase. Only `println`.
- `String` doesn't exist as a type name here. Only `Str` — confirmed by
  grepping the actual `TypeKind` enum and `DATASTRUCTURES.md`, not assumed.
- The other conversation's own diagnosis of the `u32` mismatch above (that
  it was a struct-literal `=`-vs-`:` parsing issue) was wrong — the actual
  errors were plain `TYPE-101` type mismatches, not parse errors at all,
  and the script already used `=` correctly throughout.
- `GcRef.new(...)`, `Unique.new(...)`, `.into_shared()`, and
  `frame_arena.alloc(...)` as explicit constructor/conversion calls were
  never checked against real source in that conversation and don't appear
  anywhere in this codebase either — treat as unconfirmed, not as an
  established API, until someone actually checks `MEMORY_MODEL.md`'s own
  account of how `GcRef`/`Unique`/`Shared`/`ArenaRef` actually get
  constructed.



## Loop power-ups

Also raised during the same exploratory testing that found the
condition/struct-literal ambiguity (§5.8 in `PARSER_RULES.md`). Checked
each one directly against the source rather than assume from the
feature name alone — two are real gaps, two are partially there
already:

- **Labeled loops** (`break 'outer` / `continue 'outer`) — genuinely not
  present. No lexer token, no AST field, nothing. A real gap for
  anything doing a broad-phase/grid/archetype search with early exit
  from a nested loop, which is exactly the kind of code this project's
  own fixtures already lean toward (see the diagonal-grid scan above).
- **Range-based `for`** (`for i in 0..100`, no backing list allocated) —
  half true. A range is a real expression (`BinOp::Range`/`RangeIncl`, real
  binding-power table entries) and `for i in 0 .. 100` runs, but eagerly: the
  interpreter evaluates the range to a `List` first, so the "no backing list"
  part is missing, and `0..100` written without spaces does not parse.
  Probably the cheapest of the four to close.
- **Loop expressions** (`let x = loop { ... break 42 }`, the loop
  itself evaluating to the `break` value) — not present.
  `StmtKind::Loop` exists (bare `loop { }` already parses) and `break
  <value>` itself parses and is even type-checked (`type_infer.rs`
  infers the break value's expression type) — but `StmtKind::Loop` is a
  *statement*, there is no `ExprKind::Loop`, and the break statement's
  own type is hardcoded to `void` regardless of its value's type. The
  value is computed and immediately discarded; nothing plumbs it back
  out as the loop's result.
- **Completion clauses** (Python/Zig-style `while cond { } else { }`,
  runs only if the loop finished without a `break`) — not present, no
  trace of it anywhere in the grammar or AST.

Same status as traits: recorded so it doesn't need re-deriving, not
scoped or prioritized. Range-based `for` is the standout "probably
worth doing first" candidate purely because the hard part (the
expression itself) is already done; the other three are each their own
real design-and-build effort.

## Findings from a second external test session (verified by execution)

A pasted transcript of another assistant's exploratory testing was run
against the real compiler, scenario by scenario, rather than taken on
faith. Most of it matched what was already known (generics, nested
patterns, tier checks, precedence, short-circuiting all passed). What
it actually turned up:

**Fixed in the delivery that recorded this section:**

- Global `const` items type-checked but were never evaluated by the
  interpreter, so reading one panicked with `undefined name`.
  `run_program` now evaluates them before `main`, retrying constants
  whose initializer refers to one declared later in the file, and
  reports a constant cycle at startup. Assigning to one is now
  `NAME-007` (`AssignToConst`); a local that shadows a constant's name
  stays assignable.
- `List<List<int>>` did not parse: `>>` is one lexer token. The cursor
  now splits it (`eat_generic_close`), see `PARSER_RULES.md` §5.9.
- `Dictionary<K, V>` was missing from `structurally_compatible`, so any
  annotated dictionary failed with a `TypeMismatch` against
  `Dictionary<?T, ?T>`. Same recurring bug class as `Set`/`Queue`/
  `Stack` before it.
- A lambda return type annotation (`fn(x: int) string { ... }`) parsed
  `string` as the whole body and reported two unrelated `NAME-001`
  errors. Lambdas have no return type syntax by design; the parser now
  reports one `PARSE-004` on the annotation itself.
- An unknown method on a struct reported both `TYPE-103` and
  `TYPE-104`. The `Call` arm now tells the callee's `Field` node it is
  a callee (`callee_field_pending`), so only `TYPE-104` fires. The
  earlier note in `GENERICS_RULES.md` calling this a known wart is
  updated accordingly.

**Still open, confirmed by execution:**

- ~~A bare unsuffixed literal into a sized-integer field or `let`
  (`P { n = 10 }` with `n: u32`) is still `TYPE-101`.~~ Fixed by
  context-driven literal typing, see "Built" below.
- ~~`type` aliases are not transparent~~, ~~an unknown method on an
  `enum` value passes sema and panics at runtime~~, ~~calling a
  function-typed struct field is `NoSuchMethod`~~ and ~~a `TypeMismatch`
  from unifying generic arguments carries `Span::at(0)`~~: all four fixed,
  see "Built" below.
- The implicit calls of operators and `for-in` into a trait method are not
  tier-checked: `a == b` and `a < b` run a hand-written `eq` or `partial_cmp`
  with no check against the caller's tier. Every other call to a method is
  checked (`TIER-005`; slices S4a and S4b). Slice S5 settled it: every operator
  trait, `Iterator` and the prelude traits are `LOW`, and a `LOW` method can be
  called from every tier, so a check on the implicit call could never fire.
- A hand-written impl of a prelude trait is `LOW` (`TIER-016` otherwise), so its
  body may not call a `HIGH` function, read or write a `static`, or build a
  collection. A helper such as a ranking function has to be `@tier(low)`. This
  was chosen in the S4 specification (Q4) so that generic code at any tier can
  call the prelude traits through a bound; the alternative is a tier-agnostic
  marker for the prelude traits, which would let a `LOW` caller reach a `HIGH`
  impl.
- A tier error found in type inference (a call on a receiver, a call through a
  trait, a `TIER-016`) stops the pipeline before the tier pass runs, so a by-name
  `TIER-005` in a method body is reported only once those are fixed.
- Indexing on a user type (`a[i]`, `a[i] = v`) was accepted by sema and panicked
  at runtime until S5d, which added `Index` and `IndexSet` and a type error
  (`TYPE-136`, `TYPE-137`). The arithmetic, bitwise and unary operators and
  compound assignment were the same until S5c, and `for x in value` over a user
  type until S5b.
- Indexing (S5d) leaves these open. A tuple read by an integer literal out of
  range is not reported (the type is unknown and the run time panics), and a
  missing `Dictionary` key panics at run time. `a[1 .. 3]` is not a slice: a
  range is a `List` at run time and sema does not type a range expression, so
  it passes sema and panics ("cannot index List with List"), as before. A
  `Pool` is not indexable (`TYPE-137`); a handle lookup has no syntax.
- Operator traits (S5c) leave these open. An impl cannot take a bare type
  parameter as its right operand (`impl<T> Mul<T, Box<T>> for Box<T>` is
  `TYPE-129`); `impl Mul<double, Vec2<double>> for Vec2<double>` is the way to
  write a scalar scale on a generic vector. The explicit form `a.mul(3.0)` on a
  type with several impls of one trait resolves against the first impl, in
  sema and at run time, so another impl's right operand is a type mismatch
  there; the operator form and a call through a bound find the right impl by
  the right operand's kind. There is no `AddAssign` family: `a += b` is
  `a = a + b`. A built-in operand with no arithmetic (`list + list`,
  `bool & bool`, `-x` for an unsigned `x`) is `TYPE-139` since the thirty-first
  delivery. The table of what each operator accepts is in
  `sema/type_infer/builtin_ops.rs`, and `native_operator` in sema and
  `eval_binop` at run time still each list what numbers support, to be kept in
  step with it by hand.
- Array literals of different `dyn` shapes are still typed by their own first element as an
  argument of a method call, as the tail expression of a function body, as a tuple variant payload
  and as an argument of a generic callee (the hint covers a `let`, a plain function argument, a
  `return`, a struct field, an enum struct field and a nested literal). The method and the generic
  callee need the parameter types before the arguments are inferred, which the call arm does not
  have at that point; the tail expression needs the function's return type threaded into the body.
- A pipe stage that returns a function to be applied to the piped value (`x |> make_adder(3)`
  meaning `make_adder(3)(x)`) is not expressible: a call stage always takes the piped value as its
  first argument, and parentheses leave no node. Bind the function to a name first.
- A `for` loop over a `null` optional collection (a `List<int>?` that holds
  `null`) panics at run time, as a method call on `null` does; sema looks
  through `T?` and `T!` and cannot know the value.
- In a `for`, the items of a string and of a tuple are untyped, and the names
  of a destructured loop variable (`for (k, v) in d`) are not typed one by one,
  so sema checks neither the loop variable's parts nor, over a dictionary, `k`
  and `v`. Both predate S5b.
- `for i in 0..3` with no spaces is `PARSE-001`; `0 .. 3` works. The range
  evaluates to a `List`, so a large range allocates.
- `Display` (S5a) has no formatter argument: `to_string` returns the whole
  text, and a width, alignment or precision in a hole applies to that text,
  not to the fields inside it. An enum's struct variant prints its fields
  sorted by name, because the runtime keeps no declaration order for them
  (a struct prints in declaration order, an anonymous object in the order
  written). `Display` is not derivable, and a struct with no impl has no
  `to_string` method (`TYPE-104`) although `println` shows it structurally.
- `pub` written on a `const` or `type` item, and `@tier(...)` written on
  a `type` item, parse and are silently dropped: `ConstDecl` and
  `TypeAlias` carry no visibility or tier, and name resolution declares
  both `Private`. (`@tier(...)` on a `const` is now `PARSE-004`, see
  "Mutable globals" under "Built".)
- Struct field default values (`n: u32 = 5u32`) are now supported on structs
  (evaluated per construction site in module scope, rejected on enum variant
  fields with `PARSE-004`, missing required fields error with `TYPE-158`). A
  top-level `let` is a parse error; use `static` for a mutable global.

## Found in the small-bug round after S6 (verified by execution, parked)

Each item below was run against the build from live before the thirty-first delivery, and is
parked because the right behavior is a design choice, not because it is hard.

- `low`, `mid`, `high`, `with` and `using` are keywords, so none of them can be a function, a
  field or a method name (`struct S { with: int }`, `fn low()`, `fn using(self)` are `PARSE-001`).
  Whether they stay reserved or become contextual words is open. `Task` is a built-in type name,
  so `struct Task { .. }` fails with four `PARSE-001` errors in a row; a single "`Task` is a
  reserved type name" would be clearer.
- Indexing with a range, `a[1 .. 3]`, is typed `int`, so `let b = a[1 .. 3]` is accepted and the
  first use of `b` gives a misleading error (`type int has no method len`). Slices as values are a
  decision of their own (they are `TYPE-129` as an impl target today).
- A fixed-size array cannot be built from a literal: `let a: [3]int = [1, 2, 3]` is `TYPE-101`,
  expected `[3]int`, found `List<?T>`. The type exists; nothing produces a value of it.
- Static methods on a primitive type cannot be called: `int.zero()` is `NAME-001`.
- `Dictionary.get(k)` is typed as the value type and is `null` at run time for a missing key
  (`DATASTRUCTURES.md`). A chained `.unwrap()` on it passes sema for a struct value type and
  panics at run time ("no method 'unwrap' on 'Money'"), while `.unwrap()` on a plain struct is
  `TYPE-104`. Whether `get` should be `Optional<V>` is the open question.
- The arguments of the built-in collection methods are not type-checked in general:
  `List<u8>.push(200)` and `List<u8>.push("x")` are accepted. Only an element of `dyn` type is
  checked (S6).
- An unannotated `Dictionary.new()` learns nothing from `set`: `d.set("a", 1)` then
  `let v: string = d.get("a")` is accepted.
- The items of a `for` over a string are untyped: `for c in "abc" { let n: int = c }` is accepted.
- `@derive(Clone)` on a struct does not require its fields to be `Clone`.
- A malformed interpolation hole, `$"v = {1 +}"`, is reported as `PARSE-002` "unexpected end of
  file while parsing top-level declaration", which names the wrong place. (An escaped quote inside
  a hole is `LEX-006` and a plain quote works: write `$"{id("x")}"`.)
- `bool & bool`, `bool | bool` and `bool ^ bool` are `TYPE-139` (a bool uses `and` and `or`).
  Rust accepts them as non-short-circuit operators; adding that is a run-time and sema change
  together, if it is wanted.
- A float literal needs a digit after the dot (`3.0`, not `3.`), so that `7.double()` and `0..3`
  read as a method call and a range.

## Found while building AS1 (verified by execution, parked)

- A binding moved out inside a `using` block is still cleaned up at the end. In
  `using let u = Unique.new(g) { consume(u) }` the program prints what `consume` prints and then
  runs `dispose` on the same value. The move checker does not know `using` bindings, so a
  `dispose` that is not safe to run twice runs twice if the body also disposes by hand.
- `fail` is accepted in a function whose result is not fallible: `fn f() void { fail "x" }` checks
  clean, and a `try` around a call to it catches the failure. A `dispose` is declared `void`, so a
  `fail` inside it is accepted too. At run time a signal that leaves a `dispose` replaces what the
  block was leaving with, unless a panic is already on its way out.
- The cleanup is found by the trait name `Dispose`. A program that declares its own
  `trait Dispose { fn dispose(self) void }` replaces the prelude one, and `using` calls the impls
  of the program's trait. `Display` and `Clone` behave the same way.
- A `using` binding of a type without a `Dispose` impl is accepted and has no cleanup, also when the
  type has a method named `dispose` that is not the impl. A warning for that case is possible.
- A `let mut` binding that is assigned inside the block is cleaned up with the value it started
  with. The replacement is not cleaned up.

## Found while building AS3a (verified by execution, parked)

- A static that holds a collection is a private copy in each worker. A task that changes its
  contents (`LOG.push(..)`) changes only the copy of the worker it runs on, and a later task on the
  same worker sees the change. Assigning to the static is refused; changing what it holds is not
  noticed. A shared value (AS4) is the fix.
- A `const` whose value is a closure is not copied to the workers, so a task that uses it fails with
  an undefined name. A function declared in the program is fine.
- An `async { }` block carries every name it mentions that is bound around it, found by name
  without scoping, so a name the block declares itself can pull in an outer value of the same name
  that is then not used. If that value cannot be sent (a `Shared`), the spawn fails for a value the
  block never touches.
- The function-table entry made for an `async { }` block that runs on a worker is removed when the
  block ends, but only if no function was added after it. A block that creates a closure keeps its
  entry, so a worker that runs many such blocks grows its table.
- `Task.spawn` is refused in a run with no workers. The browser playground has none.

## Found while building AS3b (parked)

- Nothing checks the stack a host gives a worker. `WORKER_STACK_BYTES` is documented as the minimum,
  but the runtime cannot read the size of the thread or fiber that calls the worker loop. A host
  with small stacks overflows on a deep recursion inside a task, which ends the process and is not
  an error the program can see.
- The default executor wakes every parked caller on each `wake`. With many idle workers, queuing one
  task wakes all of them and all but one go back to sleep. A wake that says what changed (a task
  queued, a task ended) or one condition variable for each waiter would avoid it. For a handful of
  workers the cost is small.
- The executor sees no task. A host cannot give one task a priority, pin it to a core or keep the
  tasks of one job together, because it only runs worker loops. Per-task job submission was the
  alternative that was not chosen (`docs/ASYNC_SYNC_DESIGN.md`, "AS3b decisions"); a host that needs
  that would need a second method on the interface.
- `Executor::run` blocks, and the thread that calls it runs `main`. A host whose frame loop owns the
  main thread cannot start the program and return to its loop. A fiber host that runs a worker on the
  same thread as `main` would also share that thread's output capture, which is attached per thread.
- The native backend has no executor. How its runtime lends threads is part of AS8.

## Found while building AS4a (parked)

- A function value is not `Send` to sema, but a function declared in the program can be sent at run
  time today (a lambda cannot). Sema cannot tell the two apart from the type alone, so AS4b has to
  decide whether a declared function gets a type or a flag of its own, or whether a function value
  stays refused. Settled in AS4b: a declared function has a type of its own and is `Send`.
- `Sync` for a collection follows its elements, which assumes that a shared view of a collection is
  read only. That holds for a borrow at LOW. Whether it holds for a shared handle at HIGH is for AS6
  (scopes), where `Sync` is first used.
- A user enum with no payload needs `impl Send` like any other type. The prelude's `Ordering` is the
  one type that has both markers without an impl. A shortcut for plain data was not added.
- `unsafe impl` is accepted in every tier, and no tool lists the trusted impls of a program. An
  `ubel` command or a lint that lists every `unsafe impl` would make them easy to audit.
- A marker impl is reported at the impl and names the field in the text. The span of the field
  itself is not used.

## Found while building AS4b (parked)

- A task cannot be followed through a function return, a parameter, a field or a collection, so a
  function that returns a task for its caller to spawn cannot be written, and neither can a helper
  that takes a `Task<T>` and spawns it. A spelling for a `Send` task in a signature (a bound on the
  task type) would fix both. It was to be settled with AS7 (async in traits), which added no spelling
  (see "Found while building AS7" below).
- The `declared` flag is not visible. A function value is shown as `fn(int) int` whether it is a
  function of the program or a closure, so a hover or an error cannot say which one it is.
- A function put in an array, a dictionary or a tuple loses the flag, which also refuses the common
  case of a table of declared functions. A table whose type cannot change (a tuple, a constant
  array) could keep it. A mutable collection cannot.
- A type that is still unresolved when the task is spawned counts as not known, so a value whose
  type a later statement fixes would be refused.
- Three guards in the AS4b code are not reached by any test, fixture, doc example or sema test, found by a
  panic probe: the note that an expression-position short declaration makes of a task (a statement
  `t := work(1)` is a `let`), the carrying of the async mark through `substitute`, and the branch for a
  type that is still unresolved at the spawn. They are harmless, and a later slice can remove them or
  give them a test.
- The error names the first value that is not `Send`. Fixing it can show the next one.

## Found while building AS4c (parked)

- A read through a handle is a copy, so `let c = w.items; c.push(1)` changes the copy and nothing else.
  That is the rule (a read is a copy), and nothing warns about a change to a copy that is thrown away.
  A lint for a method that changes its receiver, called on a value that was read out of a handle, would
  catch the common case.
- The cost of an access is the size of the contents: the cell is decoded whole on every read, and
  encoded whole again after every write or method call. Decoding only the part a path reaches is
  possible, because the node table is a graph with one root, and it is the first thing to do if a
  `SyncShared` of a large collection is slow.
- Two different handles locked in opposite order by two tasks can still wait for each other. The
  same handle twice is reported. A fixed order of locks, or deadlock detection, belongs with AS5.
- A wait for a `SyncShared` lock goes through the executor since AS5a. The default executor wakes every
  parked caller on any wake, so a wake that concerns one lock stirs every waiter of every other
  object. A wait queue for each object is the fix if it shows.
- A fiber that parks while it holds a lock is reported as a second lock by another fiber on the same
  thread, because the holder is recorded as a thread, not a task.
- The messages of `TYPE-148` and `TYPE-149` settle an integer literal inside a type and show `int`. The
  element type of an array literal is a variable of its own and still shows as `?T10` in them:
  `Atomic.new([1, 2])` says `List<?T10>`.
- A value whose type is still unresolved at `SyncShared.new` is let through, so a `List.new()` that a
  later statement fixes as a list of something that is not `Send` is found when the program runs.
- Three lines of `sync_ops.rs` are reached only by a handle that holds itself (the nesting limit) or
  by a path that ends on another handle; they have no test of their own beyond the limit.
- `SyncShared.update(w, f)` holds the lock while `f` runs, so a closure that waits for another task that
  needs the cell stops both. There is no timeout and no `try_lock`; AS5 has the lock types that do.

## Found while building AS5a (parked)

- A weaker `MemoryOrder` changes nothing in the interpreter: every ordering runs as `SeqCst`, and only
  the choice of one is checked. Native code is where `Relaxed`, `Acquire` and `Release` start to differ.
- An ordering that came from a variable is checked when the program runs, as a panic, not by the type
  checker. A program that declares its own `MemoryOrder` with other variants gets the same panic for a
  variant that an atomic does not know.
- An `Atomic` holds an integer or a `bool`. There is no `Atomic<double>`, no atomic handle, and no
  `compare_exchange_weak`, `fetch_nand` or `fetch_update` with a closure.
- A host that runs Ubel code on a thread it started, outside `run`, has no executor attached to the
  thread, so a lock wait there polls with `yield_now`. The host should call `park::attach` on the
  thread, and the embedding notes should say so.
- The `ready` condition of a lock wait is true a few instructions before the lock itself is free, so
  a woken waiter can find it taken and park again. It costs a retry and never a wrong answer.

## Found while building AS5b (parked)

- A line that starts with `*` continues the line before it: `*g += 1` after `println(x)` reads as
  `println(x) * g += 1`. The parser reads a unary `*` at the start of a statement as a binary one, as it
  does for any operator. A newline rule (a line that starts with a unary operator starts a statement) or a
  warning would remove the trap; for now the line before ends with `;`.
- The type recorded for an expression is kept by its span, and a field access and the name it starts with
  have the same span (`r.n` and `r`), so the later one replaces the earlier. Code that looks the type of
  such a name up by span gets the type of the field. `TYPE-153` finds the guard through the binding of the
  name instead. Other lookups of that kind would need the same care, or distinct spans.
- A method that changes its receiver, called through a read guard, changes the copy that the guard holds
  and the change is thrown away without a word, as for a read of a `SyncShared`. A lint for a method that
  changes `self`, called through a read guard, would catch the common case.
- `TYPE-153` refuses every write that starts at a read guard, including one that goes through a handle in
  the contents (`r.h.n = 1` where `h` is a `SyncShared`), which would not touch the guard's copy.
- `TYPE-153` follows a read guard kept in a struct field, a list, a dictionary or a tuple. The AS5b mutation pass found that `h.g.n = 5` passed sema and panicked when the program ran. A path through any other type is not followed, and the interpreter refuses that write when the program runs.
- Two locks taken in opposite order by two tasks can still wait for each other, and so can a task that
  holds a guard and joins a task that needs the lock. Neither is found. A fixed order of locks, or
  deadlock detection, is a later step.
- A `RwLock` that writers keep busy can starve its readers once a writer waits, and one that readers
  keep busy can starve a writer only until the writer waits. Neither has a bound.
- A guard that is used after its block is a run-time panic. A check that a guard does not leave its
  block (a return, a store in a longer-lived value) needs a notion of where a value may go.
- The cost of taking a lock grows with the size of what it holds: the contents are decoded for each
  guard and encoded again when a guard that writes ends.
- The try and timed forms came with AS5e part 2.

## Found while building AS5c (parked)

- A wait holds a worker thread, so a program in which every worker waits for something only a queued task
  can give cannot finish: with `UBEL_WORKERS=1`, a producer on a bounded channel and a consumer that are
  both tasks hang, and so do two tasks that wait on one another with any number of workers below two. The
  pool cannot see it. Ways out: start one more thread when every worker waits (as the thread pools of .NET
  and of tokio's `block_in_place` do), run queued tasks while a worker waits (needs a rule against deep
  nesting), or an async-aware channel that gives its worker back (AS5e). The first way out was built in AS5f, as the
  `block_in_place` of tokio.
- Nothing detects a deadlock on a channel: `recv` on a channel that nobody will send to or close waits for
  good, on the main thread too. A channel does not count its senders, so a forgotten `close()` is that
  case.
- `recv` gives `null` for nothing, so a channel of an optional type cannot be told apart from a closed one
  by `recv` alone.
- A message shows the element type of a channel that nothing has settled as `?T8`.
- There is no `try_send`, no timeout (AS5e, with a time type), no `select` (parked), no channel of no
  places that makes a sender and a receiver meet (`Channel.bounded(0)` is a panic), and no way to open a
  closed channel again.
- The cost of a send and of a receive grows with the size of the value: it is encoded when sent and
  decoded when received.

## Found while building AS5d (parked)

- Every wait holds its worker thread, so a `Barrier` for `n` tasks needs `n` workers when all `n` are
  tasks: with `UBEL_WORKERS=1` or `2`, three tasks at a barrier of 3 never finish, and with 3 or 4 they do.
  The main thread counts as a party without a worker. The same holds for a task that waits on a `Condvar`
  or a `Semaphore` for something only a queued task can give. The ways out are those of AS5c, and AS5f built the first.
- Nothing detects a deadlock: a `wait` that nobody will notify, an `acquire` that nobody will release and a
  barrier that fewer than `n` tasks reach wait for good, on the main thread too. A notification sent
  before the waiter joined the queue is lost, as in Rust, so the loop that checks the condition is the
  program's job and nothing lints a `wait` that is not in a loop.
- A `Condvar` is not tied to one mutex: two tasks may wait on it with different mutexes. Rust documents
  that as allowed to panic. Nothing here refuses it, and it works.
- The default executor wakes every parked caller on any wake, so a `notify_one` or a `release` wakes
  every parked task, and all but one go back to waiting.
- A `Semaphore` has no upper bound (`release` may pass the start count), no `acquire_many`, no permit that
  `using` releases, and no promise about who gets a permit: a task that arrives just after a `release` may
  take it ahead of one that has waited. `Barrier` and `Condvar` have no timeout (AS5e, with a time type),
  and a `Barrier` has no `parties()` or count of waiting tasks apart from the print.
- The changes of a guard are put back when it starts to wait, so they are in the mutex for every other
  task while it waits. A `fail` or a panic after the wait discards only what was changed since.

`interpreter/condvar.rs`, `semaphore.rs` and `barrier.rs` (AS5d) are the state behind the three types. A
`CondvarCell` is a queue of waiters, one flag each: a task joins it while it holds the mutex, `notify_one`
takes the oldest off and sets its flag and `notify_all` takes them all, so a notification is never stored for
a later waiter. A `SemaphoreCell` is one atomic count with a count of waiters, and a
`BarrierCell` is a count of arrivals behind a small mutex with the round number in an atomic, because the
condition a waiter parks on may only read atomics. `GuardCell::wait_on` in `guard.rs` does the work of
`cv.wait(g)`: it stores the copy, joins the queue, lets the lock go, parks, takes the lock again and loads a
fresh copy, and holds nothing in between so that a drop in that time lets nothing go twice.
`interpreter/eval/sync_prims.rs` runs the constructors and the methods, `sema/type_infer/waits.rs` types
them, and `SyncKind::Condvar`, `Semaphore` and `Barrier` are the types (arity 0). `crates/rd_parser/tests/
waits.rs` covers them, and the three cells and `guard.rs` have unit tests.

## Found while building AS5e part 1 (parked)

- A wait lasts at least as long as asked and nothing more is promised: the default executor wakes every parked
  caller on any wake, so a timed waiter may wake early, look at its condition and park again for what is left,
  and a host that only has the polling default of `park_until_deadline` wakes up every millisecond. Tests
  assert a lower bound on a wait and never an upper one. There is no clock that a test can set.
- `recv_timeout` gives null for a timeout and for a closed empty channel, as `recv` does for the second, so
  only `is_closed()` tells the two apart, and a channel of an optional element cannot be told from either.
- `Duration` has no `Task.sleep(d)`, no `int * Duration`, no constructor from a `double` and no saturating or
  checked forms: a result out of range is a panic. `as_secs` and the others cut off the rest. `Instant` has no
  wall-clock time and cannot be turned into a date, and the numbers of one run mean nothing in another.
- The native backend does not know `Duration` or `Instant`. What it does with a type it does not know is a
  located "not supported yet" error, which has not been tried for these two.
- A timed wait is not a deadlock detector: a wait with a long time on a condition nobody will set ends at the
  time, and a program that waits with no time still waits for good.

`interpreter/time.rs` holds the clock and the checked arithmetic of the two types (a `u64` of nanoseconds, a
monotonic clock counted from the first use) with the messages of the panics and the print formats.
`interpreter/eval/time_prims.rs` runs the constructors, the methods and the operators, and
`sema/type_infer/time.rs` types them. The timed waits are `SemaphoreCell::acquire_until`,
`ChannelCell::recv_until` and `GuardCell::wait_on_until`, each a loop that looks at its condition, parks through
`park::park_until_deadline` and, when the time runs out, looks once more so that a change that came at the
deadline is not lost. `CondvarCell::park_until_deadline` also takes the waiter off the queue when it gives up.
`crates/rd_parser/tests/time.rs` covers the types and the timed waits, and the cells, `time.rs`, `executor.rs`
and `park.rs` have unit tests.

## Found while building AS5e part 2 (parked)

- A `Task.spawn` that appears only inside the hole of an interpolated string (`println($"{Task.spawn(f()).join()}")`)
  is not found by the scan that decides whether the run needs worker threads: sema accepts the program and the
  run stops with "`Task.spawn` is not available here: this run has no worker threads". A spawn in a plain
  statement works. Found by the tests of this slice, older than it, and not changed here.
- A `try_*` or `*_timeout` guard that was not taken cannot be asked about: the only effect is that the `using`
  body does not run. Code that has to run when the lock was busy goes after the block, and an else form of
  `using` is not built.
- A `*_timeout` call on a lock the same task holds is an error and not a wait, and a `try_*` call on it gets
  nothing. A timed writer that waits holds back new readers, as a plain waiting writer does.
- An awaited `AsyncMutex` lock is taken on the current thread and parks that thread like a `Mutex`, so it does
  not give its worker back while it waits: the worker starvation above holds for it too. The plan for it is
  AS5f, a replacement worker when a worker is about to wait (the `block_in_place` model of tokio, decided with
  the user on 2026-12-13).
- A spawned task that needs an `AsyncMutex` that its awaiter holds while it joins the task is a deadlock that
  nothing detects. An awaited inner task that takes the lock the outer task holds is the "already locked by this
  task" error, because an unspawned task runs on the thread of its awaiter.
- Leaving the `await` out of `m.lock()` of an `AsyncMutex` gives `TYPE-114` ("`*`/`deref` requires a reference
  type") that names `Task<AsyncMutexGuard<T>>`. A hint that says to `await` the lock would need a suggestion on
  that code or a diagnostic of its own.
- A `Condvar` waits with a `MutexGuard` only, so there is no wait for a notification under an
  `AsyncMutexGuard`. An async-aware wait for a notification is not built.

`interpreter/lock.rs` has `acquire_until` (a deadline, with a final look at it) and `try_acquire`; `guard.rs`
makes a guard that was not taken (`GuardCell::is_untaken`), which `eval_using` skips with the bindings before it
ended. `LockKind::AsyncMutex` and `SyncObject::AsyncMutex` are the lock of an `AsyncMutex`, `TaskState::Lock`
is its lock task and `Interpreter::await_lock` runs it. `sema/type_infer/locks.rs` types the forms
(`check_awaited_lock_guard`, `is_thread_bound_guard`) and `SyncKind::AsyncMutex` and `AsyncMutexGuard` are the
types. `crates/rd_parser/tests/lock_try.rs` covers it, and `lock.rs` and `guard.rs` have unit tests.

## Found while building AS5f (parked)

- A thread that cannot be started leaves its request counted, so the pool believes that an extra worker is on
  its way and starts fewer than it needs. Before AS5f no such worker existed, so this is the old behaviour at
  worst. The count would need an answer from the host when the start fails.
- The cap and the keep-alive are `PoolLimits` of `PoolShared::with_limits`. No flag, environment variable or
  API call of the interpreter sets them.
- Nothing detects a deadlock. A wait that no task will end holds its thread for good, and the tasks queued
  behind it start more workers up to the cap, which is then the end of the growing and the rest wait.
- A timed wait counts as a wait for all its length, and so does a wait on a task that is still running.
  A wait on a task that is still queued runs that task on the waiting thread and is not counted.
- The growing is lazy: a task that waits with nothing queued behind it starts no thread, which matches the
  numbers of tokio but is later than its `block_in_place`, which hands the work over at once.
- Each extra worker has its own interpreter and 128 MiB of address space for its stack, so a program that
  reaches the cap of 512 reserves 64 GiB of address space and builds 512 interpreters.
- The wiring that marks a worker as an extra one (`index >= workers` in `run_main_with_pool`, which calls
  `extra_started` and lets the worker retire) is covered by the unit tests of `PoolShared::next_for` and
  `extra_started`, and by no program-level test: the limits are not settable from the interpreter, so no test
  waits out the 10 second keep-alive. A mutant that treats every worker as a normal one survives the run
  of the tests for that reason, and differs only after the keep-alive.

## Found while building AS6 (parked)

- Unknown members of a built-in namespace are not seen by sema: `Task.nonsense()` and `Math.nonsense(1)` pass
  `ubel check` and panic when the program runs. The members are listed for completions (`builtins/mod.rs`) and
  nothing checks a call against that list. Older than AS6, and a sema-accepts and run-time-panics case.
- The check of the borrows of a scope reads assignments and `&mut`. A call that changes a value through a
  method (`x.push(1)`) is not seen, and neither is a write through an alias made before the block, because a
  HIGH list is a shared reference. The interpreter hands the task a copy, so nothing can go wrong there, but a
  native backend that shares the memory of a borrow would have to close both.
- A `Scope` cannot be written as a type, so a helper function cannot spawn into the scope of its caller. A helper
  can build and return the tasks, and the block spawns them.
- Cancellation is cooperative. A loop that neither awaits nor waits has to ask `Task.cancelled()`, and a task
  that never does holds the end of its scope for good, because the end of a scope waits with cancellation
  suppressed.
- A cleanup that runs while its task unwinds from a cancellation is cancelled too, so a wait inside a `Dispose`
  (a `send` that has to wait for room, a `recv`) ends at once with the cancellation. A cleanup that has to
  wait cannot.
- A task that spins (a loop on `Task.cancelled()`) holds a worker for good. The pool counts waits and not
  spinning, so with fewer workers than spinning tasks the others do not start.
- `t.cancel()` on a task that has not been started with `Task.spawn` or in a scope is a run-time panic, and
  sema does not say so.
- A task that is still running when the program ends, and whose handle was dropped, is not reported. The
  reporter of the failures of tasks nobody awaited is set for the whole process.
- What cancelling a task does to a task it is joining depends on who runs the joined task: one that the joiner
  runs inline is cancelled with it, one that another worker runs stays detached and keeps running. Both
  end the wait of the joiner. A `Task.spawn` task is detached by design, and the inline case is the only one
  where the joiner is inside it.
- A task cancelled before a worker starts it never runs, so its first `using` is never entered and nothing
  tells the handle apart from a task that ran and was cancelled.

## Found while building AS7 (parked)

- A task that a function returns is still not known to be `Send`, so a helper such as
  `fn keep(j: dyn Job) Task<int> { return j.run() }` cannot have its result spawned by the caller (`this task
  is not known to be Send`). An async trait method works because the call that builds the task is the one that
  is spawned. The question of a spelling for a `Send` task in a signature, which the AS4b entry above placed
  with AS7, stays open.
- There is no `dyn Job + Send` (`PARSE-001` at the `+`). A `dyn` is `Send` only through the traits of its
  trait, so a trait cannot say per use whether its tasks may be spawned: it names `Send` as a supertrait and
  every impl needs an `impl Send`.
- A task built by a call through a bound or a `dyn` and handed to a helper through a parameter is not
  followed, like every task that goes through a parameter.
- The box of a `dyn` async call (A18) and the note at the call site in LOW are not built. The interpreter has
  no box and no note severity exists. The native backend work owns both.
- An impl of an async trait method has to be `async`, so a plain method that returns a task from an async
  function (`fn run(self) Task<int> { return Task.spawn(go(self.n)) }`) does not implement it, though the
  types agree. This is the decided exact match, and a later relaxation could accept either form.

## Built

**Unsuffixed integer literals: full context-driven typing (Rust style).**
Decided in the session that added the `ubel` and `ubel-lsp` stubs, built
in the one after. An unsuffixed integer literal now takes its type from
where it is used, so `P { n = 10 }` with `n: u32`, `let x: u8 = 5`,
`f(3)` where the parameter is `i16`, `u32_var + 1`, a literal `match`
pattern against a `u8`, and `return 255` from a `u8` function all
type-check, with the existing `TYPE-120` range check applied to the
inferred width. A literal with nothing to constrain it stays plain `int`
(full 64-bit range).

How it works, in `sema/type_infer.rs`:

- An unsuffixed literal starts as a fresh type variable that remembers
  its value and span (`infer_int_literal`). Unifying it with a concrete
  integer type range-checks the value and binds the variable
  (`try_unify_int_lit`, called from the top of `unify`). Unifying it with
  another literal variable merges the two, so `[1, 2, 300]` bound to
  `List<u8>` reports only the `300`. Unifying it with a float, string,
  struct or anything else is an ordinary mismatch, so `let f: float = 5`
  stays `TYPE-101` (write `5.0`).
- A literal directly under unary `-` is checked as the negative value it
  denotes, so `let x: i8 = -128` is accepted and `let x: u8 = -1` is
  `TYPE-120` instead of wrapping.
- Whatever is still open when a function body, method body or const
  initializer ends is settled as plain `int` (`finish_int_literals`). A
  few spots need a concrete shape immediately (a method receiver, an
  `await` operand, a type-dependent format spec) and settle the literal
  as `int` on the spot (`default_if_int_lit`).
- A format spec that depends on the type (precision, `+`, zero-pad, a
  numeric base) settles an open literal as `int`, because the runtime
  only implements those on plain `int`. Width, fill, alignment and `?`
  leave it open. The practical effect: `let n = 255` used as `{n:+}` and
  later as `let b: u8 = n` is a mismatch, reported instead of silently
  printing without the spec.
- The width each literal ended up with is recorded in
  `SemaContext::int_literal_types` (keyed by the literal's `Span`), only
  for the widths the runtime represents differently from plain `int`
  (`u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`, `usize`). The
  interpreter has no static types, so `Interpreter::set_int_literal_types`
  hands it that table before `run_program`, and `eval_expr` builds the
  sized `Value` for a recorded literal. Every driver that runs a program
  after sema sets it: `ubel run`, the `pipeline` and `diagnose`
  examples, and the wasm playground.

Deviation from the original plan: the plan called for coercing a plain
`Value::Int` at runtime at each boundary (annotated `let`, struct field,
call argument, return, assignment, and a sized-integer binary operation
with a plain operand). The built design resolves the width statically in
sema and records it, which covers every boundary without a per-boundary
runtime hook and keeps range checking in one place. A sized/plain mix at
runtime is still a clear panic (`type mismatch in binary op`), never a
guessed width. That panic is only reachable when sema could not type the
literal (see the gaps below).

Also changed: ordering comparisons (`<`, `<=`, `>`, `>=`) on the sized
integers and `f32`/`f64` were rejected as `TYPE-118` although the
interpreter compares them fine. `binop_result`'s orderable list now
includes them.

Known gaps of the literal typing work, recorded rather than hidden:

- Builtin method arguments are not type-checked at all: a builtin method
  signature carries only a return shape and an arity. So
  `list.push(200)` on a `List<u8>` stores a plain `int`, and a later
  `list[0] + 100` is a runtime panic. This predates literal typing
  (`push(200)` was equally untyped), and fixing it means giving builtin
  signatures parameter types.
- `{x:x}`, `{x:+}` and `{x:05}` on a sized integer are still rejected
  (`TYPE-115` and friends) and the runtime only implements them on plain
  `int`. Extending both is a design choice (what `{:x}` prints for a
  negative `i8`).
- A literal that meets an unresolved type (`Unknown`) is settled as
  `int`. If the other side turns out to be sized at runtime, the mix
  panics. One way to reach this: a user function named like a global
  builtin, for example `fn floor() i16`, and then `floor() - 1`. Observed,
  not traced further.
- Range patterns over sized integers (`1..=5`) and a literal pattern
  that is negative and suffixed are unchanged by this work. `1..=5` does
  not currently reach the pattern parser at all: the lexer reads `1.` as
  a double.
- A call whose first argument starts with a parenthesized expression,
  `assert((c & 255) == 255, "msg")`, fails to parse. Observed while
  writing fixtures; parser behavior, unrelated to literals.
- A plain `int` expression above 2^53 still goes through `f64` in
  `promote_numeric`.

**Mutable globals: `static`, HIGH tier only.** Decided in the session
that added the `ubel` and `ubel-lsp` stubs, built in the one after the
literal typing work.

```
[pub] static NAME: Type = expr
```

- The type annotation is required. Many functions assign to a static, so
  its type must not depend on which body happens to be inferred first.
  A missing `:` is one `PARSE-001`, and the rest of the declaration is
  skipped (`recover_to_decl`) so its leftover tokens are not reported a
  second time as a stray top-level item.
- Private unless marked `pub`. `pub` is recorded on `StaticDecl` and
  becomes meaningful once the module system lands.
- Only `@tier(high)` code may read or write a static (`TIER-015`,
  `StaticAccessOutsideHigh`). That covers an assignment target, an
  interpolation hole (`$"{N}"`, which the tier checker did not walk
  before) and a lambda body. The way around it is to read the static in a
  HIGH function and pass the value in. A static's own initializer is
  checked as HIGH code.
- A `const` is unchanged: immutable, tier-agnostic, readable from every
  tier. A `const` initializer that reads a static is `NAME-008`
  (`StaticInConst`), since a const is evaluated once at startup and
  re-evaluated when it had to wait for a later constant.
- `@tier(...)` written on the item itself is checked in
  `parse_item_or_block`: on a `const` it is `PARSE-004`, on a `static`
  `@tier(mid)` and `@tier(low)` are `PARSE-004` and `@tier(high)` is
  accepted as a redundant spelling. A tier BLOCK around either
  (`@tier(low) { const N = 1  static S: int = 0 }`) is not an own
  annotation: the block's tier is for the functions in it, and
  `apply_block_attrs` never gives a const or a static a tier.
- Statics are assignable (`DefKind::Static`, unlike `DefKind::Const`), so
  `NAME-007` does not fire for them. A local of the same name shadows a
  static, as it does a const.

Runtime. `Environment::snapshot` is a plain clone of the scope stack, and
`call_function` replaces the interpreter's environment with a clone of
the function's closure for every call. A global kept in a scope would be
copied in, assigned to, and discarded when the call returned, so an
assignment in one function would never be seen by another. Statics
therefore live in `Interpreter::statics`, a name-keyed table outside the
scope stack. `lookup` falls back to it after `env` and `write_lvalue`
checks it after `env.set`, so a local still shadows a static. Heap values
(a list, a struct) are shared by reference as everywhere else, which
makes `STATE.hits += 1` work. Initializers run in the same startup retry
loop as constants, so a static can refer to a constant or another static
declared later in the file, and a cycle is reported the same way
(the message reads "initializing static `P`"). Initializers are assumed pure, since a
deferred one is evaluated again.

**Taking down the confirmed bugs.** Four bugs from the "Still open,
confirmed by execution" list, each reproduced before it was touched, plus
three problems found on the way because they sat in the same code.

1. **`type` aliases are transparent.** `type Score = int` makes `Score`
   and `int` the same type, in both directions, with no cast. An alias to
   a primitive, a collection, a generic struct instance, a function type,
   an alias of an alias, a generic alias (`type Wrapped<T> = Box<T>`), and
   an alias declared after its use all work, and the alias's target types a
   bare literal (`type Byte = u8` wraps at 8 bits).
   - `collect_alias_sigs` expands every alias to a fixpoint BEFORE any other
     signature is collected, so a struct field, a parameter or a const
     written with an alias already sees the real type. Each round converts
     the aliases not yet done; one that mentions a not-yet-expanded alias is
     skipped (`alias_blocked`) and retried. A round with no progress means a
     cycle, reported as the new `TYPE-121` (`TypeAliasCycle`) once per alias
     in it, with an `Unknown` target so uses do not cascade.
   - An alias target is stored in terms of `Param(i)` for the alias's own
     generics and substituted per use (`expand_alias`), the same mechanism a
     generic struct's field types use. A wrong argument count is
     `GenericArgCountMismatch` (`TYPE-108`). Struct and enum generic
     arities are registered first so a wrong count inside an alias target is
     caught too.
   - It had to go further than type annotations. A struct literal
     (`P { x = 1 }`), an associated call (`P.origin()`), an enum variant of
     any payload shape (`C.Red`, `C.Rgb(1, 2, 3)`, `C.Named { .. }`) and a
     struct or enum PATTERN written with the alias must behave as the real
     name does. Sema routes those lookups through `type_def_of`, which
     follows an alias to the struct or enum definition. The interpreter has
     `Interpreter::type_aliases` (alias name to target name, built at
     startup) and `canonical_type`, so the values built through an alias
     carry the REAL type name and a method written on `Point` finds a value
     built as `P { .. }`. Patterns take the same table through the new
     `PatternTables { enums, aliases }`. Before this, `P { x = 3, y = 4 }`
     passed sema and the interpreter panicked (`no method 'sum' on 'P'`).
2. **Methods on an enum value.** Two defects, one cause. An unknown
   method on an enum with no `extend` block passed sema, because an enum
   only got a methods table when an `extend` added a method, and nothing
   was checked without one; it now yields `NoSuchMethod` (`TYPE-104`), as
   a struct does. And a VALID method declared in `extend Color { .. }`
   passed sema and then panicked (`no method 'is_red' on enum`), because
   the interpreter dispatched user methods on structs only. Enum values now
   dispatch through the same `method_table`. An associated function on an
   enum (`Color.make()`) was rejected as an unknown variant; a name that is
   not a variant but is an associated function now falls through to the
   associated-call path.
3. **A function-typed struct field is callable.** `c.cb(4)` where
   `cb: fn(int) int` is type-checked as a call of the field (arguments
   against the field's parameter types, the result typed from its return
   type) in sema and runs in the interpreter. A real method with the same
   name wins over a field, in both, since a method is looked up first.
   Calling a field that is not a function is still an error, and a name
   that is neither a method nor a field is still `NoSuchMethod`.
4. **Nested mismatches point at the expression.** `structurally_compatible`
   had no span, so every nested comparison (a function's parameters and
   return type, a generic's arguments, a dictionary's key and value, an
   inner element type) invented `Span::at(0)`. It now takes the span of the
   outer `unify`, which fixes all six sites at once.

Found on the way:

- `Color.nothing()` reported `UnknownVariant` twice, once for the callee
  `Field` and once for the `Call`. The callee no longer reports it.
- A wrong generic argument count inside an alias target
  (`type Worse = Box<int, int>`) is reported at the alias itself, not
  left to surface at some use of it.
- Every doc that listed the four bugs as open (this file and the public
  project status page) now records them as fixed.

Known gaps of the bug work, recorded rather than hidden:

- Constructing through an alias to a NON-struct (`type Score = int`, then
  `Score { x = 1 }` or `Score.new()`) is not checked, see the open list.
- A struct literal through an alias to a generic struct with arguments
  (`type IntBox = Box<int>`, then `IntBox { value = 4 }`) infers
  `Box<?T>` and relies on the surrounding context to fix `T`.
- An alias's own `pub` is still parsed and dropped, as for a `const`.

Known gaps of the static work, recorded rather than hidden:

- `pub` on a `const` or `type`, and `@tier(...)` on a `type`, are still
  parsed and dropped. `@tier(...)` on a `const` was the decided part and
  is now an error.
- A static whose initializer has side effects may run it more than once,
  because a deferred initializer is evaluated again. The assumption that
  initializers are pure is the one constants already carry.
- `pub` on a static is recorded but has no effect until `summon` lands.

**Traits, slice S1a.** `impl Trait for Type` is usable and checked. See
`docs/TRAITS_DESIGN.md`, section 0, for the decisions and the slice plan.

- Before this, every impl that named a trait was skipped by sema and by the
  interpreter, so `impl Shape for Sq { fn area .. }` followed by `q.area()`
  was `NoSuchMethod`: a trait impl could not be used at all.
- Sema collects each trait (`collect_trait_info`) with its signatures
  written against an abstract `Self` (a reserved `Param`), and checks every
  impl against it in `register_trait_impls`: a missing method (`TYPE-123`), a
  method the trait lacks (`TYPE-124`), a signature mismatch with `Self`
  replaced by the implementing type (`TYPE-125`), an overlapping impl
  (`TYPE-128`), and a name after `impl` that is not a trait (`TYPE-122`). A
  default method is inherited when the impl omits it.
- Dispatch: the impl's methods go into the type's method table with an
  inherent method winning, in either declaration order; a name two traits
  supply with no inherent method is ambiguous (`TYPE-127`) and is resolved
  with `Trait.method(value)`, which also reaches a trait method an inherent
  one shadows. The interpreter keeps a per-trait table
  (`trait_method_table`) beside the flat `method_table`.
- A call made THROUGH a trait (`self.area()` in a default method) runs the
  trait's method. Sema records those calls in `SemaContext::trait_call_sites`
  and the interpreter dispatches them through the per-trait table, so an
  inherent method of the same name is never reached through a bound.
- `Self` now resolves everywhere: the implementing type in an `impl`,
  `extend` or struct, the abstract `Self` in a trait. An `impl` or `extend`
  whose target is a type alias applies to the real struct.
- Reported instead of ignored (`TYPE-129`): an impl for a built-in type, a
  generic trait, an associated type, an impl for a generic type.

Known gaps of S1a, recorded rather than hidden:

- Bounds were not enforced: `fn f<T: Shape>(x: T)` was accepted for any `T`,
  and a method call on an unbounded type parameter was unchecked. Closed by
  slice S1b, below.
- Tiers on trait methods are not built (slice S4); every trait method is
  `HIGH`, the default.

## Decided, not yet built

**Traits, slice S1b.** Bounds are enforced. See `docs/TRAITS_DESIGN.md`,
section 0, for the decisions and the slice plan.

- Before this, `fn total<T: Shape>(x: T) int { return x.area() }` called
  with `total(5)` passed sema and panicked at run time ("no method `area` on
  `int`"), and so did the same function without any bound. Sema now enforces
  the bound where a bounded parameter is instantiated and resolves a method
  call on a type parameter through its bounds.
- Bound names are validated once per declaration (`register_generic_bounds`):
  a name that is not a trait is `TYPE-122`; a built-in trait name, a bound on a
  type alias parameter and a bound on a method's own generic parameter are
  `TYPE-129` rather than being ignored.
- `push_generic_scope` now carries each parameter's bounds, and
  `install_def_scope` installs a declaration's bounds and parameter names for a
  body that does not push its generic scope (a generic function body, an
  `extend` or `impl` body on a generic struct).
- Obligations (`require_bound`, `check_obligations`) are raised at a generic
  function call, a struct literal, an enum variant construction, an associated
  function on a generic struct and a type annotation naming a bounded struct
  or enum. They are settled at the end of the body in source order, after
  literal types, and an unresolved argument is not an error.
- A bounded generic function keeps its bounds when held in a variable: the
  bounded function's type is mapped back to its definition
  (`fn_type_defs`), so `let f = total; f(7)` is `TYPE-126`.
- A method call on a type parameter with no bound is `TYPE-130`; with bounds
  that lack the method it is `TYPE-104`. Calls resolved through a bound are
  recorded in `trait_call_sites`, so the trait's method runs.
- Reference and ownership wrappers are peeled before a bound is checked, which
  can only miss a violation.

Known gaps of S1b, recorded rather than hidden:

- A method's own generic parameter is not scoped in sema (its type is
  unknown), so a bound on one is `TYPE-129` and a method call on such a value
  is unchecked. (Built in S3c.)
- `where` clauses, bounds with arguments and bounds naming a built-in trait
  wait for S2 and S3.
- A struct literal written with an annotation that names a bad argument
  (`let h: Holder<Plain> = Holder { .. }`) is two diagnostics, one at the
  annotation and one at the literal; each is a real violation at its own
  position.

**Traits, slice S2a part 1.** The prelude traits exist. See
`docs/TRAITS_DESIGN.md`, "What S2 settled" and "What S2a part 1 settled".

- `PartialEq`, `Eq`, `PartialOrd`, `Ord` and `Clone` plus the `Ordering` enum
  are declared in Ubel source (`rd_parser/src/prelude.rs`) and injected by
  `parse()` with spans in a reserved range. A program that declares one of the
  names keeps its own.
- What a type satisfies follows the runtime: integers and `string` all five,
  floats not `Eq` or `Ord`, `bool` and `char` not ordered, a struct what it
  derives, an enum `PartialEq` and `Eq`, collections none.
- `T: Ord` and the others work as bounds, imply the traits beneath them, and
  allow `==`, `<` and the methods on a value of type `T`. Without the bound
  the operator is `TYPE-131`.
- `eq`, `ne`, `partial_cmp`, `lt`, `le`, `gt`, `ge`, `cmp` and `clone` can be
  called on a built-in or derived value directly, and through the qualified
  form `Ord.cmp(a, b)`.
- A hand-written impl of one of the five was `TYPE-129` in this part; S2b
  accepts it.

Known gaps of S2a part 1, recorded rather than hidden:

- `==` on a struct without `PartialEq` is still reference identity.
- An enum is `PartialEq` and `Eq` whatever its payload types are.
- Two lists with equal elements are not `==`, and a list is not `PartialEq`;
  list equality is reference identity at run time.
- `char` has no ordering because `<` is not defined on it.
- A tuple literal does not parse as a nested call argument
  (`need((1, "a"))` is a parse error); bind it first. Found while testing, not
  related to traits.

**Traits, slice S2a part 2.** `Hash`, `Hasher` and the `Dictionary` key
requirement. See `docs/TRAITS_DESIGN.md`, "What S2a part 2 settled".

- `Hasher` is a prelude struct (`Hasher.new()`, `state.finish() u64`) and
  `Hash` a prelude trait (`hash(self, state: Hasher) void`). `hash` is native:
  it folds the receiver's `compute_hash` into the state, order-sensitively.
- `Hash` is satisfied by integers, `string`, `bool`, `char`, tuples and
  optionals of hashable elements, enums and structs that derive it; not by
  floats, and `Hash` implies `Eq` and `PartialEq` inside a body.
- A `Dictionary` key must be `Hash`: at an annotation, at `Dictionary.new()`
  and at the first key given to `set`, `get` or `contains_key` of an
  unannotated dictionary. Before this a struct key without `Hash` and `Eq`
  compiled and `get` returned null for an equal key.
- An alias to a dictionary is checked where it is used.

Known gaps of S2a part 2, recorded rather than hidden:

- The runtime `Dict` is a `Vec` of pairs searched by `equals`; hashing has no
  consumer, so the requirement is static only.
- `Set<T>` elements and `Linqerizer.group_by` keys are not required to be
  `Hash`.
- An unannotated dictionary learns nothing from `set`: its key type stays
  unresolved, so only the first-key check applies, and a second `set` with a
  different key type is not compared with the first.
- Raw hash values come from `DefaultHasher` and are not stable across
  toolchains; nothing may depend on them.
- `fn g() Dictionary<float, int> { return Dictionary.new() }` reports a type
  mismatch ("found void") on the returned `Dictionary.new()`, besides the key
  error. Found while testing; the `Dictionary.new()` return typing is not
  related to traits.

**Traits, slice S2b.** Hand-written impls of the six prelude traits, and the
runtime dispatch that makes `==` and the rest call them. See
`docs/TRAITS_DESIGN.md`, "What S2b settled".

- An impl of `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash` or `Clone` for a
  struct or enum is accepted and checked like any trait impl. It needs its
  supertraits (`TYPE-132`) and cannot repeat a derive (`TYPE-128`).
- `==`, `!=`, `<`, `<=`, `>`, `>=`, `contains` on every collection, dictionary
  lookup, assignment and indexing, `order_by` and `group_by` call the impl.
  Derived comparison, derived `Hash` and derived `Clone` do too, inside fields,
  tuple elements, enum payloads, collection elements and `Unique`.

Known gaps of S2b, recorded rather than hidden:

- `a < b` on a derived struct whose field has no order (`partial_cmp` gives
  `null`) panics with "comparison between incomparable values", while
  `a.lt(b)` is `false`. The operator convention predates the traits, so the two
  forms disagree.
- `order_by` accepts a key type that has no ordering (a tuple, for example) and
  leaves the list in its original order; a key is not required to be
  `PartialOrd`.
- `@derive(Clone)` does not require its field types to be `Clone`: a struct with
  an enum field derives it and clones the enum, although an enum is not `Clone`.
- Impls for built-in types, generic types and generic traits are still
  `TYPE-129` (S3).
- Tuple comparison between two variables is rejected by sema (`TYPE-101`, found
  while testing, not related to traits), so a tuple reaches the impls through
  `contains` and the dictionary methods only.

**Traits, slice S3a (built).** Supertraits, `trait B: A + C`: an impl needs the
impls beneath it (`TYPE-132`, for every trait), a bound implies them, a default
body sees them, and a cycle is `TYPE-133`. The prelude declares its own. See
`docs/TRAITS_DESIGN.md`, "What S3a settled".

Known gaps of S3a, recorded rather than hidden:

- The `@derive` prerequisite check still reads the derive list
  (`DeriveRequiresOther`) instead of the declared supertraits. The two agree for
  the six prelude traits.
- A link missing two levels up is reported at each impl that depends on it:
  `impl Y for S` and `impl Z for S` with `trait Z: Y` and `trait Y: X` and no
  `impl X for S` give two diagnostics. The prelude chain does the same: an
  `impl Eq` with no `PartialEq` followed by an `impl Hash` gives two.

**Traits, slice S3b (built).** Generic traits (`trait Convert<T>`), bounds with
arguments (`T: Convert<int>`, `T: Convert<U>`) and generic supertraits
(`trait Wide<T>: Convert<T>`), with one impl of a trait per type. See
`docs/TRAITS_DESIGN.md`, "What S3b settled".

Known gaps of S3b, recorded rather than hidden:

- Several impls of one generic trait for one type (`impl Convert<int>` and
  `impl Convert<string>` for the same type) are not allowed: the second is
  `TYPE-128`. Allowing them needs the arguments at run time, because generics are
  erased and a bound such as `T: Convert<U>` could not choose between the impls, or
  a restriction to concrete bound arguments, plus inference that picks the impl
  from the expected type.
- An unknown type name is not reported anywhere in sema: `fn g(b: Nope)` and
  `fn h(b: List<Nope>)` check clean, and so does a bound's argument
  (`T: Convert<Nope>`). Found by probe while testing bound arguments; it is older
  than S3b.
- The `Self` bound that `collect_trait_info` inserts for a trait is never read
  while the trait's signatures are collected (removing the line changes nothing).
  The default bodies get their own.

**Traits, slice S3c (built).** A method's own generic parameters with bounds
(in a struct, an `extend` or `impl` block and a trait, where an impl repeats the
generics exactly) and bounds on a type alias parameter. See
`docs/TRAITS_DESIGN.md`, "What S3c settled".

Known gaps of S3c, recorded rather than hidden:

- A method's own parameter with the name of an enclosing parameter shadows it
  without a diagnostic (`struct Box<T> { fn m<T>(self, x: T) T }` is accepted).
  Rust rejects this; the choice for Ubel is open.
- A type parameter prints as `<generic param #N>` in a diagnostic raised after
  its scope has ended, such as an alias bound unmet by a parameter of a generic
  function signature, and the `TYPE-126` suggestion for a parameter says to add
  an impl where a bound on the parameter is what is missing. Inside a body the
  name is written. The same holds for a bounded struct before S3c.
- A bound's diagnostic is settled after the call's arguments, so it can come
  out after a type mismatch on a later line of the same body.
- A generic method makes a trait unusable as `dyn Trait` under Rust's rule. Not
  decided; S6 settles it.
- An alias's bound arguments are converted after the aliases are expanded, so a
  use inside another alias's own definition checks the trait but not its
  arguments.

**Traits, slice S3d (built).** Impls and `extend` blocks for primitives, tuples and
arrays, and hand-written prelude traits where a built-in type lacks them. See
`docs/TRAITS_DESIGN.md`, "What S3d settled".

Known gaps of S3d, recorded rather than hidden:

- No expression produces a `[N]T` value. An array literal is a `List<T>` and does
  not unify with `[3]int` (`let a: [3]int = [1, 2, 3]` is `TYPE-101`), so an array
  impl is checked by sema and can be called on a parameter of that type, but no
  program runs one. A method that does not exist on such a parameter is not
  reported either (the type has native `List` methods the checker does not list).
- A function without `self` in an `extend` block for a primitive can be declared
  but not called: `int.zero()` is `NAME-001`, since `int` is not a path.
- A tuple impl for elements other than the default integer type is hard to reach:
  tuples are not unified structurally with integer literals
  (`let p: (long, int) = (1, 2)` is `TYPE-101`), and an undecided literal counts
  as `int` when the impl is looked up.
- A diagnostic that names a tuple with an undecided integer literal in it writes
  the literal's variable (`(?T14, string)`).
- A native method of a built-in type wins over an `extend` method of the same name
  without a diagnostic (`extend string { fn len(self) int { .. } }` is never
  called as `s.len()`).
- Several impls of one trait for types of one kind (two tuple types of one
  arity, `int` and `long`) are `TYPE-128` because a call cannot tell them apart.
  Telling them apart needs the exact type at run time.

**Traits, slice S3e (built).** Impls and `extend` blocks for generic types and the
generic built-in collections. See `docs/TRAITS_DESIGN.md`, "What S3e settled".

Known gaps of S3e, recorded rather than hidden:

- Impls for `Pool<T>` and `Handle<T>` are reported. A written `Pool<T>` or
  `Handle<T>` converts to the unknown type in sema (a `Pool` value is only made by
  `with pool<T>`), so an impl has nothing to be checked against. They were agreed
  as targets before this was known. Making a written `Pool<T>` a real type touches
  the tier and arena-escape checks and is its own piece of work.
- A prelude trait cannot be written by hand for a collection. The run time compares,
  hashes and clones a collection by identity and the operators do not consult user
  impls for one, so an impl would not drive `==`. Giving collections user-defined
  comparison is a language question.
- An unsatisfied conditional impl is worded as a missing impl: `Box<Plain>` is
  reported as not implementing `Show` with the suggestion to add `impl Show for
  Box<Plain>`, although an impl for `Box<T>` exists and the missing piece is
  `Show for Plain`. The call-site error for a method call names `Plain` instead.
- The ambiguity message (`TYPE-127`) writes a type with an undecided integer
  literal inside it with the literal's variable (`Box<?T12>`); the messages that
  go through the reported-type path write it as `Box<int>`.
- Two traits that both give a generic head a method of one name are reported as
  ambiguous at an unqualified call even when their impls are for disjoint
  instances (`Box<int>` and `Box<string>`); a call cannot tell the instances
  apart at run time.
- Associated types, blanket impls and nested impl patterns (`Box<List<T>>`) stay
  deferred.

**Traits, slices S4 to S6.** Decided 2026-10-03, built one delivery at a
time: D1 nominal traits; D2 static and dynamic dispatch; D3 the recommended
v1 coherence rules with the orphan rule, blanket impls and explicit
implementation deferred; D4 all four levels of trait contents; D5 the six
derives as prelude traits, then the language-item traits one at a time; D6
bounds enforced through bodies; D7 a tier hybrid (trait-level default tier,
per-method tier, implementers match it, a method can override), specified
before S4; D8 `extend` inherent only and `impl Trait for Type` for traits.
See `docs/TRAITS_DESIGN.md`.

Design questions that were presented as options and answered. Each gets
its own delivery with fixtures; the choice is recorded here so it is not
re-opened by accident.

Nothing is currently in this state. The two decisions recorded here
(unsuffixed integer literals and mutable globals) are both built, see
"Built" above.

**Still open:** struct field default values (`n: u32 = 5u32`). The
literal decision it depended on is built, so this can be taken up next.
Options: a field initializer with constant expressions, constructors via
`extend` (already works), or `@derive(Default)`. Recommended: a field
initializer.
