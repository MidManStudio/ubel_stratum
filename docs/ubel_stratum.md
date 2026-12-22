# ubel_stratum

## Overview

Core compiler crate for Ubel Stratum: the AST definitions, semantic
analysis passes (name resolution, type inference, tier checking, borrow
checking, move checking), the tree-walking interpreter, and error
management. Lexing and parsing live in the separate `ubel_stratum_rd`
crate.

## Modules

### `ast/declarations.rs`

**What it does:** Declaration node types (functions, structs, enums,
traits, impls, parameters).

**Decisions:**
- Added `ParamKind::Discard { ty }` for `_: Type` parameters. Kept
  separate from `ParamKind::Named` rather than reusing `Named` with the
  string `"_"` as a name, since a discarded parameter has no binding at
  all: `_` is its own lexer token, never `Ident("_")`, and there is no
  expression production for a bare `_`, so nothing could ever read it
  back even if it were stored as a name.
- No `default` field on `Discard`. A caller-omittable default is about
  what callers can skip supplying; that is orthogonal to whether the
  callee can read the parameter, so pairing the two did not make sense.
- New `StaticDecl { attributes, visibility, name, ty, value, span }` and
  `Item::Static` for `static NAME: T = expr`. `ty` is a required
  `&Type`, not an `Option` like `ConstDecl::ty`: the parser rejects a
  static with no annotation. `StaticDecl` carries `visibility`, which
  `ConstDecl` still does not. It carries no tier: a static is always HIGH,
  and the only tier that can exist is an own `@tier(...)` attribute, which
  the parser checks.
- `TraitDecl` has `supertraits: &[TraitBound]`, one entry per name in
  `trait B: A + C<int>`, each with the span of its own name so a diagnostic about
  a supertrait points at it. The field is empty when no `:` follows the name.
  `TraitBound { name, args, span }` is the one shape for a trait written with its
  type arguments: it is also what `GenericParam.bounds` holds (`T: Convert<int>`)
  and `ImplBlock` carries the arguments of its trait as `trait_args`
  (`impl Convert<int> for X`). `ImplBlock.is_unsafe` is set by `unsafe impl` (AS4a).

**Tests:** see `sema/tests.rs`, referenced under `sema/name_resolution.rs`
and `sema/type_infer.rs` below.

### `sema/name_resolution.rs`

**What it does:** Pass 1 of semantic analysis. Builds the symbol table
and resolves every name reference to a definition.

**Decisions (`static` items):**
- New `DefKind::Static` (`symbol_table.rs`), declared top-level with the
  item's own `visibility`, so `pub static` is `Public` and the default is
  `Private`. It is not `DefKind::Const`, so the `NAME-007` assignment check
  does not apply: a static is assignable.
- `Resolver::in_const_initializer` is set while a `const` initializer is
  resolved. `resolve_name` reports `NAME-008` (`StaticInConst`) when an
  identifier inside it resolves to a `DefKind::Static`. A static
  initializer is resolved with the flag clear, so it may read constants and
  other statics.

**Tests:** `sema/tests.rs`,
`test_sema_discard_param_on_free_function_does_not_report_self_outside_method`;
`crates/rd_parser/tests/statics.rs` for `static`.

### `sema/type_infer.rs`

**What it does:** Pass 2 of semantic analysis. Builds the type table,
infers expression types, and checks function signatures against call
sites.

`sema/type_infer/marker_traits.rs` (AS4a) holds the rules of `Send` and `Sync`:
`marker_status` says whether a type has a marker (`bound_status` asks it before any wrapper is
peeled), and `check_marker_impls` checks every `impl Send` and `impl Sync` against the fields of
its type (`TYPE-145`) and every `unsafe impl` against the traits that may be unsafe
(`TYPE-146`). `crates/rd_parser/tests/send_sync_markers.rs` covers them.

`sema/type_infer/task_send.rs` (AS4b) holds the `Task.spawn` check. `note_task_creation` records what
an async call takes, `begin_capture` and `end_capture` what an `async { }` block takes from outside
it, `note_local_binding` the task an immutable local holds, and `check_spawn_send` asks
`marker_status` of all of it when the task is spawned (`TYPE-147`). `SemaType::Function` carries
`declared`, which `erase_declared` and `fn_join` keep from reaching anything that could hold a
closure. `crates/rd_parser/tests/task_send.rs` covers it.

`MethodShape.is_async` (AS7) carries the `async` of a trait method into the impl check, where it is compared
and printed (`TYPE-125`). A call that resolves to an async method is recorded by the span of its callee in
`async_trait_calls`, at `call_through_bounds`, at `infer_qualified_trait_call` and on a built-in receiver, and
`is_async_callee` reads that set, so `note_task_creation` treats the call like a call of an async function.
A call on a named type finds the method through `async_methods`, which the impl check fills for every async
method of a trait the type implements. `TaskNotSend.bound` words the suggestion for a type parameter or a
`dyn`. `crates/rd_parser/tests/async_traits.rs` covers it.

`interpreter/sync_cell.rs` (AS4c) is the backing of `SyncShared`. A `SyncCell` holds one value as `Sent`
behind a `Mutex`, records the thread that holds the lock, and hands out a `SyncGuard` that builds a
private copy (`load`) and replaces the contents (`put`). `interpreter/eval/sync_ops.rs` is every way
in: `eval_place` follows a chain of fields and indexes once and turns what comes after the first handle
into `Step`s, `sync_set_path`, `sync_modify_path` and `sync_method` run a write, a compound assignment
and a method call under one lock (letting the outer lock go when the copy holds another handle), and
`sync_namespace_call` is `SyncShared.new`, `load`, `store` and `update`. `get_field` and `index_read`
look through `Unique`, `Shared` and `SyncShared`. `sema/type_infer/sync_shared.rs` types the three
functions and checks `Send` (`TYPE-148`). `crates/rd_parser/tests/sync_shared.rs` covers it, and
`sync_cell.rs` has unit tests of the lock.

`interpreter/park.rs` (AS5a) is how a thread waits: `attach` gives a thread the executor of the run
(`run_main_with_pool` does it for each worker and for `main`), `park_until` waits through it, and `wake`
tells its waiters that something changed. A thread with no executor polls with `yield_now`. `attach_blocking` gives a worker thread its pool, and a wait that has to wait tells it (`Blocking::begin` and `end`), so that the pool starts an extra worker through `Executor::start_extra_worker` when a task is queued and every worker able to run is held by a waiting task (AS5f). `interpreter/pool.rs` counts the tasks that wait and the extra workers, and an extra worker with nothing to do for 10 seconds retires. `crates/rd_parser/tests/workers_grow.rs` covers it, and `pool.rs`, `park.rs` and `executor.rs` have unit tests. `SyncCell` is
the first user: it counts its waiters, parks on `owner == 0`, and wakes after it lets the lock go.
`interpreter/sync_prim.rs` holds `SyncObject`, the one thing a `Value::Sync` points at, and `AtomicCell`,
whose value is the canonical bits of one `AtomicU64`. `interpreter/eval/sync_prims.rs` runs `Atomic.new`
and the methods of an atomic, and checks the `MemoryOrder`. `sema/type_infer/atomics.rs` types them
(`TYPE-149`, `TYPE-150`) and `SemaType::Sync { kind, args }` is the type. `crates/rd_parser/tests/atomics.rs`
covers it, and `sync_prim.rs` and `park.rs` have unit tests.

`interpreter/cancel.rs` holds the `CancelToken` of a task and of a scope (AS6): a flag, the token above it, a second token for a task that a `join` runs inline (`CancelToken::joined`), and the
token the running thread works for. `park_until` and `park_until_deadline` end with `Err(Cancelled)` when that
token is cancelled while the task waits, `cancel::suppress` turns that off for the end of a scope and for the
lock that a cancelled `cv.wait` takes again, and `Signal::Cancelled` unwinds like a panic. `Value::Scope` holds a
`ScopeData`, the token of a scope and the slot of every task spawned in it, and the end of the `using` that
binds it waits for them (`Interpreter::finish_scope`). `TaskState::Captured` is `t.capture()`, and `SlotRef` in
`TaskState::Spawned` reports the failure of a task whose handle was dropped, through `interpreter/detached.rs`.
In sema, `scopes.rs` types the calls on a scope and on a task handle and `scope_borrows.rs` is the lexical check
of the borrows of a scope block (`TYPE-157`).

`interpreter/lock.rs` (AS5b) is the lock behind `Mutex` and `RwLock`: a `LockCell` holds the contents as
`Sent` behind a mutex that is held only to read or replace them, and the lock itself as a state taken by a
compare-exchange, with the owner, a count of waiters and a count of waiting writers. `acquire` parks through
`park.rs` and tells a thread that holds the lock that it does; `release` wakes when someone waits. `acquire_until` (a deadline, with a last look at it) and `try_acquire` (no
wait) are the timed and the try forms (AS5e part 2), and a cell of `LockKind::AsyncMutex` is the lock of an
`AsyncMutex`, whose `m.lock()` is a `TaskState::Lock` task that `await_lock` runs when it is awaited. A try or
timed call that gets nothing gives a guard that was not taken (`is_untaken`), and `eval_using` skips the body.
`interpreter/guard.rs` is `Value::Guard`: a `GuardCell` takes the lock, holds a private copy, and ends by
putting the copy back or discarding it; `eval_using` ends each guard it bound, with the discard flag set when
a panic is unwinding, and `Drop` lets a lock go that a guard never ended. `get_field`, `set_field`,
`index_read`, `index_write`, `eval_method_call` and the `Deref` arms of `eval_expr` and `write_lvalue` look
through a guard. `interpreter/eval/sync_prims.rs` runs `Mutex.new`, `RwLock.new` and the calls that give a
guard. `sema/type_infer/locks.rs` types them (`TYPE-151` to `TYPE-154`); `SyncKind` has the lock and guard
kinds, and `using_inits` and `guards_live` carry the two guard rules. `crates/rd_parser/tests/locks.rs` covers
it, `crates/rd_parser/tests/lock_try.rs` covers the try and timed forms and `AsyncMutex` (AS5e part 2), and
`lock.rs` and `guard.rs` have unit tests.

`interpreter/channel.rs` (AS5c) is the queue behind `Channel`: a `ChannelCell` holds `Sent` items in a
`VecDeque` behind a mutex that is held only to push or pop, with the length, the closed flag and a count of
waiters kept in atomics, because the condition a waiter parks on may only read atomics. `send` waits on a full
bounded channel and gives `false` once the channel is closed, and `close` takes the same mutex that `send`
checks under, so nothing is queued after it returns. `interpreter/eval/sync_prims.rs` runs `Channel.new`,
`Channel.bounded` and the methods. `sema/type_infer/channels.rs` types them (`TYPE-155`), and
`SyncKind::Channel` is the type. `crates/rd_parser/tests/channels.rs` covers it, and `channel.rs` has unit
tests.

`interpreter/condvar.rs`, `semaphore.rs` and `barrier.rs` (AS5d) are the state behind `Condvar`, `Semaphore`
and `Barrier`. `GuardCell::wait_on` in `guard.rs` is `cv.wait(g)`: it puts the copy back, joins the queue of
waiters, lets the lock go, parks, takes the lock again and refreshes the copy. `interpreter/eval/sync_prims.rs` runs the
constructors and methods, `sema/type_infer/waits.rs` types them, and `SyncKind::Condvar`, `Semaphore` and
`Barrier` (arity 0) are the types. `crates/rd_parser/tests/waits.rs` covers them, and the three cells have
unit tests.

`interpreter/time.rs` (AS5e) holds the clock and the checked arithmetic of `Duration` and `Instant`, two values of
nanoseconds in a `u64` that are `Value::Duration` and `Value::Instant` in the interpreter and `SemaType::Duration`
and `SemaType::Instant` in the checker. `interpreter/eval/time_prims.rs` runs their constructors, methods and
operators and `sema/type_infer/time.rs` types them. The timed waits are `SemaphoreCell::acquire_until`,
`ChannelCell::recv_until` and `GuardCell::wait_on_until`, which park through `park::park_until_deadline`, a call
of the new `Executor::park_until_deadline`. `crates/rd_parser/tests/time.rs` covers them.

**Tests:** `sema/tests.rs`,
`test_sema_discard_param_type_is_enforced_at_call_site`.

**Decisions (context-driven typing of unsuffixed integer literals):**
- An unsuffixed `Literal::Int` is a fresh type variable that remembers
  its value and span (`infer_int_literal`; `int_lit_vars` maps the
  variable number to its `IntLitUse` list, `int_lit_sites` lists every
  literal site seen). `unify` calls `try_unify_int_lit` right after
  resolving both sides: a concrete integer type range-checks every
  literal behind the variable (`TYPE-120`, `bind_int_lit`) and binds it;
  two literal variables merge; an ordinary variable takes the literal's
  type; `Unknown` absorbs; an `Optional<T>` unifies its payload with the
  literal; anything else settles the literal as `int` and unifies again
  so the mismatch reads the way it did before. `int_type_range` is the
  one table of integer types, their ranges and display names, and
  deliberately excludes `float`/`double`.
- A literal directly under unary `-` goes through `infer_int_literal`
  with the negated value and records the operand span, so the type's
  most-negative value is reachable and `-1` for an unsigned type is
  rejected.
- `finish_int_literals` runs at the end of each function body, method
  body and const initializer. It settles anything still open as plain
  `int` and records the final width of each literal in
  `SemaContext::int_literal_types`, but only for widths the interpreter
  represents differently from plain `int`. `default_if_int_lit` settles
  one variable on the spot for the places that need a concrete shape
  now (method receivers, `await`, `unwrap_reference`, and
  type-dependent format specs). It returns the resolved type, never the
  stale id of an already-settled variable.
- `check_format_spec` settles an open literal only for a spec that
  depends on the type (precision, `+`, zero-pad, a numeric base), since
  the runtime implements those on plain `int` only. Width, fill, align
  and `?` leave it open.
- `binop_result`'s orderable list now includes the sized integers and
  `f32`/`f64`, and an open literal variable, so `a < b` on two `u32`
  values is no longer `TYPE-118`.
- `display_type` shows an open literal variable as `{integer}`.

**Decisions (traits, slice S1a):**
- `traits: HashMap<DefId, TraitInfo>` is filled by `collect_trait_info`:
  every required signature and default method, written against the abstract
  `Self`, the reserved `Param` whose index equals the trait's generic arity.
  `register_trait_impls` checks each `impl Trait for Type` against it
  (`TYPE-122` to `TYPE-129`) and registers the impl's methods, and the
  defaults it does not override, into `struct_methods`.
- `add_trait_method` keeps one table entry per `(type, name)`: an inherent
  method wins (`trait_entries` records which entries a trait put there), and a
  second trait supplying the name marks it in `ambiguous_methods`.
  `method_origins` lists the supplying traits for the message.
- `self_type` is what the written type `Self` means (the implementing type, or
  the abstract `Self` in a trait); `current_bounds` maps a type parameter to
  its trait bounds (today only the abstract `Self`, bounded by its own trait
  in a default body). `call_through_bounds` resolves `x.m()` on such a
  receiver through the bounds and records the callee span in
  `SemaContext::trait_call_sites`. `infer_qualified_trait_call` handles
  `Trait.m(value, ..)`.
- `register_generic_arities` now runs unconditionally first, and
  `target_type_def_id` follows a type alias.

**Decisions (traits, slice S1b):**
- `register_generic_bounds` runs right after `register_generic_arities`. It
  validates every bound name once per declaration (`TYPE-122`, or `TYPE-129`
  for `Hash`, a type alias parameter and a method's own generic parameter)
  and records the resolved bounds in `generic_bounds`, keyed by the
  function, struct or enum and then the parameter position. The written
  parameter names go in `generic_param_names`.
- `push_generic_scope` returns a `GenericScope` (names and bounds) and fills
  `current_bounds` from the parameters' bound names, so the bounds follow the
  names. A body that does not push its declaration's scope (a generic function
  body, an `extend` or `impl` body on a generic struct) calls
  `install_def_scope`, which sets `current_bounds` and the display names in
  `param_names` without making the names resolvable as types.
- A method call whose receiver (wrappers peeled by `peel_wrappers`) is a type
  parameter goes through `call_through_bounds` when bounds are in force and is
  `TYPE-130` when none are.
- `Obligation { ty, trait_def, span }` is raised by `require_bound` where a
  bounded parameter is instantiated: `call_return_type` (the callee's bounds
  are found through `fn_type_defs`, so a bounded function held in a variable
  keeps them), `instantiate` (a struct literal or enum variant, which now takes
  the span), the associated-function call on a generic struct, and
  `ast_type_to_sema` for an annotation naming a bounded struct or enum.
  `bound_status` answers yes, no or not yet; a built-in type answers no, a
  type parameter is looked up in `current_bounds`, a named type in
  `trait_impls` once `impls_registered`, an unresolved variable stays
  pending. `check_obligations` runs from `finish_body_checks` after integer
  literals are settled and reports in span order; signature-time obligations
  that had to wait are flushed at the end of `collect_signatures`.

**Decisions (type aliases, enum and field calls, nested spans):**
- `collect_alias_sigs` expands every `type` alias to a fixpoint before any
  other signature is collected (`alias_expansions: HashMap<DefId,
  AliasExpansion { arity, target }>`, `alias_prepass`, `alias_blocked`).
  `ast_type_to_sema`'s `Named` arm calls `expand_alias`, which substitutes
  the use site's generic arguments into the stored target (written with
  `Param(i)` for the alias's own generics), so an alias is replaced by its
  target and is never a type of its own. No progress in a round means a
  cycle: `TYPE-121` once per remaining alias, expanding to an unknown type.
- `type_def_of(name)` is the lookup for a type NAME in expression and
  pattern position (struct literal, associated call, enum variant path); it
  follows an alias to a struct or enum definition. Six sites use it instead
  of `top_level_def`.
- The instance-method branch of the `Call` arm treats a user struct OR enum
  as "has a possibly empty methods list" (an enum only has an entry when an
  `extend` adds a method, which is why an unknown method on a plain enum
  used to fall through unchecked). A struct field named like the called
  member and not shadowed by a method is called as a field
  (`calls_a_field`): the call is typed by `call_return_type` on the field's
  function type.
- `has_static_method` exempts an associated function from `UnknownVariant`
  in both the `Call` arm and the callee `Field` arm; the callee arm also
  stays silent when it is a callee, so `Color.nothing()` is one report.
- `structurally_compatible` takes the `span` of the outer `unify` and uses
  it for every nested unify. Its six `Span::at(0)` are gone.

**Decisions (`static` items):**
- `collect_static_sig` records the declared type before any body is
  inferred (the parser guarantees one exists), and `infer_static_body`
  unifies the initializer with it and then calls `finish_int_literals`,
  exactly as a const does, so `static HP: u8 = 250` types its literal as a
  `u8`. Assignments to a static go through the ordinary `Assign` path, so
  the declared type is enforced at every one of them.

**Tests:** `crates/rd_parser/tests/int_literal_typing.rs`, the eight
`ok_int_literal_*` and five `err_int_literal_*` fixtures under
`tests/fixtures/`, and two end-to-end cases in
`crates/cli/tests/cli_tests.rs`.

**Decisions (this delivery, `@derive(Eq, Hash, Ord, PartialOrd,
Clone)`, and real `<`/`<=`/`>`/`>=` operators for `Str` and structs):**
- `check_derive_attrs` now recognizes all six derive trait names
  (`PartialEq`, `Eq`, `Hash`, `Ord`, `PartialOrd`, `Clone`), all
  struct-only for now. The five new ones simply aren't implemented for
  `enum` declarations yet, so a request for one on an `enum` is treated
  the same as any other name the function doesn't recognize in that
  context.
- Prerequisite chain, checked directly rather than only transitively:
  `Eq` needs `PartialEq`; `PartialOrd` needs `PartialEq`; `Ord` needs
  both `PartialOrd` and `Eq` (so `@derive(Ord)` alone reports both gaps,
  not just the first one found); `Hash` needs `Eq`. That last one isn't
  a real Rust supertrait bound for `Hash`, but it's the bound every
  actual hash-map API uses in practice, and this project's whole reason
  for wanting `Hash` at all (a future `Dict` key). `Clone` has no
  prerequisite. New error: `TypeError::DeriveRequiresOther`, TYPE-117.
- New `InferCtx::struct_derives: HashMap<DefId, HashSet<String>>`,
  populated in `collect_struct_sig` alongside `check_derive_attrs`'s own
  validation. Sema's own copy, not shared with `Interpreter::
  struct_derives` (type-name-keyed, built later). Each pass re-derives
  this fact from the AST rather than one borrowing the other's table,
  matching the existing relationship between this file's struct tables
  and the interpreter's.
- `.clone()` is now a real, typed instance method on any struct that
  derives `Clone`, resolved as `Self` (the receiver's own type), zero
  arguments. Two separate places needed to know about it, not one: the
  struct-instance-method-call arm (`ExprKind::Call`) computes the actual
  return type, but `ExprKind::Field`'s own struct-field-access handling
  runs *first* whenever a method call's callee gets pre-inferred (the
  same pre-inference this file's own comments already note for
  `boxed.unwrap()`), and that handler's `is_method` check didn't know
  about derive-gated pseudo-methods at all, so it reported `NoSuchField`
  before the `Call` arm's dispatch ever ran. Fixed by teaching that
  check about `Clone`'s `.clone()` too, not just `struct_methods`.
- `binop_result`'s `Lt`/`Le`/`Gt`/`Ge` arm used to be folded in with
  `Eq`/`Ne`, unifying operand types and calling it done, with no check
  that the resulting type was actually orderable at all. Split out on
  its own now: orderable means `Int`/`Float`/`Double` (unchanged), `Str`
  (new), or a struct that's derived `PartialOrd`/`Ord` (new). New error:
  `TypeError::TypeNotOrderable`, TYPE-118. `Bool` used to reach the
  exact same runtime panic `Str` did (`eval_binop`'s `promote_numeric`,
  "arithmetic not supported on bool"); it now fails here instead, at
  compile time, with a real message. That isn't new scope, just the
  same underlying always-broken case getting a proper diagnosis instead
  of a crash.

**Tests:** the four new fixtures under `err_derive_missing_prerequisite_*`
and `ok_derive_ord_and_clone_*` / `ok_clone_deep_vs_shared_alias_*`
exercise the sema side end to end; `interpreter/value.rs`'s own test
module covers the `Value`-level comparison/hash/clone semantics these
checks gate.

**Decisions (docs/PRINT_FORMAT_RULES.md §4 leftovers):**
- `check_format_spec` extended: sign forcing and zero-padding are
  restricted to `Int`/`Float`/`Double` (same `TYPE-115` family
  `.precision` already used), a numeric base is restricted to `Int`
  alone (`Float`/`Double`/`Str` don't have a meaningful "value in hex"),
  and the alternate form is rejected outright when no base is present
  (new `TypeError::AlternateFormatWithoutBase`, `TYPE-119`: a
  spec-internal combination problem, not a wrong-type one, so it's its
  own variant rather than another `InvalidFormatSpec` case).
- `?` and a trailing base are mutually exclusive, but that check lives
  in the parser (`rd_parser`'s `parse_format_trailer`), not here:
  `Int`, the only type a base ever applies to, never diverges between
  `Display` and `debug_string` in the first place, so there's nothing
  for sema to type-check; the combination is simply never grammatically
  valid to begin with.

**Decisions (Open Decision #6, docs/MEMORY_MODEL.md §12, resolved):**
- `collect_fn_sig`/`collect_method_sig` used to resolve each param's
  type annotation (`ast_type_to_sema`) purely to build the function's
  own aggregate `SemaType::Function` for call-site checking, and threw
  the per-param result away otherwise. `seed_param` then resolved the
  exact same AST node again, independently, later, to seed the param's
  binding type for body-checking. New `seed_param_type` helper: both
  `collect_fn_sig` and `collect_method_sig` now call it right after
  resolving each param, recording that `TypeId` into
  `SemaContext::binding_types` (keyed by the param's own span, a new
  `binding_type` getter added alongside the existing `set_binding_type`)
  and into `def_types` via the param's own `DefId`, exactly what
  `seed_param` used to do itself. `seed_param` now checks
  `binding_type` first and returns early if it's already set, falling
  back to its old resolve-from-scratch behavior only for the params
  that never went through signature collection at all (there currently
  are none in practice, but this keeps the function correct rather than
  assuming that always holds).
- Confirmed empirically before touching anything, not assumed from the
  doc note that first flagged this: the bug isn't only a duplicate
  diagnostic. `collect_fn_sig` pushes the function's own generic scope
  before resolving param types; `seed_param`'s independent second
  resolution never had that scope pushed anywhere in its own call
  chain. For a free function's own generic param (`fn identity<T>(x:
  T)`), that meant the body-checking side silently treated `x` as an
  unconstrained type instead of the real `Param(0)` placeholder: `let
  y: int = x` type-checked with zero errors before this fix. Threading
  the signature-collection result through fixes both problems at once,
  since it removes the second, scope-less resolution entirely rather
  than just deduplicating whatever diagnostic it happened to produce.
- Checked the method case specifically before calling this done: inline
  struct methods were never affected by the generic-scope half of the
  bug, since `collect_struct_sig`/`infer_struct_bodies` already push the
  struct's generic scope once, around both `collect_method_sig` and
  `infer_method_body` together, so both phases already agreed. The fix
  is a pure efficiency and diagnostic-count win there, not a behavior
  change. `impl`/`extend`-block methods are a separate, already-
  documented gap (GENERICS_RULES.md "Known gaps"): neither phase pushes
  a struct's generic scope around them at all, so this fix doesn't
  touch that case either way.

**Tests:** `tests/fixtures/err_param_type_reported_once_isolated.ubl`
and `_combined.ubl` (single-report, both the ownership-wrapper and the
general named-type arity paths); `ok_param_type_single_resolution_
isolated.ubl` and `_combined.ubl` (a generic param stays correctly and
consistently typed across repeated calls with different concrete
instantiations, both for a free function and an inline struct method).
`err_unique_missing_type_argument.ubl`'s header comment updated to
match: it used to document the double-report as expected, pre-existing
behavior; it now expects a single report.

### `sema/lifetime_check.rs`

**What it does:** New pass, well-formedness checking for `[lifetime L]`
/ `[lifetime L where L outlives M]` declarations on functions and
`edge struct`s: LIFETIME-0xx (`UndeclaredLifetime`,
`DuplicateLifetimeParam`, `OutlivesCycle`). Runs right after name
resolution, before type inference, since it's purely structural and
needs neither. See docs/MEMORY_MODEL.md §9 and
docs/DIAGNOSTICS_RULES.md's `LIFETIME-0xx` entry for the full picture;
this is the first of two roadmap slices (well-formedness now, real
outlives/subset enforcement a separate, later, and much larger piece
of work).

**Decisions:**
- Scope picked from three options presented to Abdulhamid (patch the
  raw declaration text only, check declaration well-formedness plus
  every `&name` used in that same declaration's own signature/fields,
  or go straight to real region-inference-level checking): the middle
  one, "well-formedness only," covering both function lifetimes and
  edge-struct lifetimes together rather than sequencing them, per
  direct instruction.
- Deliberately does not walk method bodies or param/return types at
  all. `MethodDecl` has no `lifetime_params` of its own, only an
  enclosing struct can declare any (confirmed by reading the AST, not
  assumed), so checking a method's own `&name` usage would need a
  scope-inheritance story (does a method's `&L` refer to its enclosing
  struct's declared `L`, and if so, which enclosing struct when a
  method reaches this pass outside of `infer_struct_bodies`'s own
  generic-scope push) that this pass doesn't build. Left as a real,
  separate, documented follow-up rather than half-wired.
- `check_type_lifetimes` recurses through the full type structure
  (`List<&L T>`, tuple elements, a function type's own param/return,
  ...), not just a type's top level, so a lifetime name buried inside
  a generic argument still gets checked. Matched against
  `TypeKind`'s full 18-variant surface directly rather than assuming
  which ones could plausibly nest a `Reference`.
- Found empirically, not assumed, while scoping this delivery (see
  docs/MEMORY_MODEL.md §9's own new paragraph on this): marking a
  struct `edge` with a matching `[lifetime L]` currently changes
  nothing about how the existing arena-escape checker (§6) treats it.
  This pass doesn't fix that connection either, `is_edge` still isn't
  consulted by `check_assign_arena_escape` after this delivery, that
  remains real, separate follow-up, but it's why the module doc above
  is explicit that well-formedness checking alone doesn't make `edge
  struct` functional for the case it exists for.

**Tests:** `tests/fixtures/ok_lifetime_wellformed_isolated.ubl` and
`_combined.ubl` (a function with a valid multi-lifetime outlives
constraint, and an edge struct with a matching field, both actually
run, not just type-check); `err_lifetime_undeclared_isolated.ubl` (an
undeclared name in a `where` clause) and
`err_lifetime_cycle_combined.ubl` (the trivial self-outlives case on
an edge struct, next to otherwise-legitimate code, confirming no
cascade).

### `interpreter/value.rs`

**What it does:** Runtime `Value` representation and its core
operations: `equals`, `debug_string`, `Display`, and, as of this
delivery, `partial_cmp`, `compute_hash`, and `deep_clone`.

**Decisions:**
- `Value::Struct` gained four fields: `derives_ord`, `derives_hash`,
  `derives_clone` (booleans, same construction-time-resolved pattern
  `derives_partial_eq` already established), and `field_order:
  Rc<Vec<String>>`, field names in declaration order. `fields` itself
  is a `HashMap`, which has no defined iteration order and isn't
  guaranteed to agree between two separately-constructed instances of
  the same type, so a well-defined `partial_cmp` (field order changes
  the actual comparison result, not just the iteration) and a
  *consistent* `compute_hash` (two structurally-equal instances must
  hash equal, which an arbitrary per-`HashMap` bucket order can't
  promise) both needed a real, shared, declaration-derived order.
  Populated unconditionally for every named struct, not gated on the
  derives themselves. It costs one `Rc<Vec<String>>` clone either way,
  and unconditional population is one code path instead of two.
- `partial_cmp`: `Unique`/`Shared`/`SyncShared` all delegate to the
  *inner* value's ordering. Confirmed, and a deliberate divergence from
  `equals()` for `Shared`/`SyncShared` specifically, which compare by
  `Rc::ptr_eq` (`Arc::ptr_eq` for `SyncShared`, whose `partial_cmp` takes a copy of each side, one lock at a time). Ordering two `Shared<T>` values by raw pointer address
  would be legal Rust but meaningless to whoever wrote `a < b` (and
  non-deterministic run-to-run besides), so content is the only choice
  actually useful for sorting, unlike equality, where "same object" is
  a meaningful question on its own.
- `compute_hash`: checked variant-by-variant against `equals()`'s own
  rule for that variant, not assumed. Structural-in-`equals()` variants
  (`Struct` when derived, `Tuple`, `Unique`, `Enum` always) hash
  structurally; ptr-eq-in-`equals()` variants (`List`/`Dict`/`Queue`/
  `Stack`/`Pool`/`InlineList`/`Linqerizer`/`Shared`/`SyncShared`, and a
  non-derived `Struct`) hash the `Rc` pointer address instead of
  contents. Hashing contents there would let two *unequal* (by
  `equals()`) same-valued instances collide into looking
  interchangeable, and would break the moment either mutated after
  insertion. `Float`/`Double` hash by bit pattern with `-0.0`
  normalized to `0.0`'s bits first (`equals()`'s plain `==` says `-0.0
  == 0.0`; without normalizing, that pair would still hash unequal).
  `NaN` gets no such treatment: `equals()` already says `NaN != NaN`,
  so two `NaN`s aren't required to hash equal. `EnumPayload::Struct`
  sorts its field map by name at hash time instead of needing its own
  `field_order`-style plumbing, since enum `@derive` isn't in scope this
  delivery, and hash order only needs to be consistent, not meaningful
  to a reader the way `Struct`'s declaration order needs to be for
  `partial_cmp`. No consumer yet (`Dict` is still `Vec<pair>`, and
  `Value` having no `Hash` is why, per this file's own top doc comment),
  shipped ahead of one anyway, same precedent `move_facts.rs` set in
  an earlier delivery: real behavior, real unit tests, nothing
  user-observable different until something downstream consumes it.
- `deep_clone`: recurses through everything a struct might hold
  *except* `Shared`/`SyncShared`, which alias (bump the `Rc`, or the `Arc` for `SyncShared`) instead.
  The whole reason those two wrappers exist is deliberate, explicit
  shared ownership, so recursing through one would silently undo the
  one thing the person wrote `Shared<T>` to ask for; matches
  `Rc<RefCell<T>>::clone()` in real Rust for the same reason. `Pool`/
  `InlineList`/`Linqerizer` are a stated, known limitation: deep-cloning
  a generational slot table or a lazy pipeline's snapshot correctly is
  real, separate design work with no motivating use case yet, so they
  fall back to the same shallow `Rc`-bump the derived Rust `Clone`
  already gives every `Value` for free.

**Tests:** `interpreter/value.rs`'s own `#[cfg(test)]` module gained 10
new tests, covering numeric/`Str`/`Bool` `partial_cmp`, `NaN`
incomparability, struct comparison respecting declaration order (not
alphabetical), non-derived structs being incomparable, all three
wrapper types delegating to their inner value, hash/equals agreement
for a derived struct, `-0.0`/`0.0` hashing equal, a non-derived
struct's identity-based hash, and `deep_clone`'s two divergent cases
(a `List` field genuinely independent after cloning; a `Shared` field
still the same `Rc`).

### `interpreter/eval/expr.rs`

**What it does:** Expression evaluation: binary/unary operators,
method calls, struct/anon-object construction.

**Decisions:**
- `eval_expr` has a dedicated arm for `Literal::Int` ahead of the general
  literal arm. A literal whose span is in `Interpreter::int_literal_types`
  becomes the sized `Value` sema picked (`sized_int_from_literal`, plain
  narrowing casts, since sema already range-checked); every other
  literal stays `Value::Int`. A literal directly under unary `-` reaches
  the arm with its positive magnitude and is negated afterwards by
  `wrapping_neg`, which makes `-128` for an `i8` work.
- `eval_binop`'s `Lt`/`Le`/`Gt`/`Ge` used to go straight to
  `promote_numeric`, which only handles `Int`/`Float`/`Double`; `Str`,
  `Struct`, and anything else reached a runtime panic
  ("arithmetic not supported on {type}"). Added a new match arm ahead of
  the numeric path, gated on either operand being `Str`/`Struct`/
  `Unique`/`Shared`/`SyncShared`, that calls `Value::partial_cmp`
  directly. The existing numeric path is untouched, not folded into
  `partial_cmp` here, since it already works and this delivery's job
  didn't include touching it. `TYPE-118` has already gated this at sema
  time for well-formed programs, so `None` from `partial_cmp` here (an
  interpreter-only test that skips sema, or a genuinely incomparable
  runtime pair) becomes a panic, not a silent wrong answer.
- `eval_method_call`'s struct dispatch: a user-defined `method_table`
  entry is still checked first (an explicit `fn clone(&self)` a person
  writes themselves wins), and only once that lookup misses does
  `.clone()` get checked against `derives_clone`, calling
  `Value::deep_clone`. Mirrors sema's own resolution order for the
  same reason.
- `apply_format_spec` (docs/PRINT_FORMAT_RULES.md §4 leftovers): a
  numeric base (`x`/`X`/`o`/`b`) builds its own sign/prefix/zero-pad/
  digits string directly (`render_int_with_base`) rather than reusing
  the general path, since those three all need to land between each
  other in a specific order (sign, alternate-form prefix, zero-fill,
  then digits, e.g. `-0x00ff`) that the general decimal path never
  had to think about. A negative `Int` renders as its 64-bit two's-
  complement bit pattern in the chosen base, matching Rust's own
  `{:x}` on a signed integer, not a `-` sign plus the magnitude's
  digits. Zero-padding ignores `align`/`fill` entirely when both are
  present (the well-established convention this feature is modeled
  on, Rust's own `format!`, does the same). It always pads
  immediately before the digits, after any sign and prefix.
- `eval_method_call` (MEMORY_MODEL.md §9's Open Decision #5, method-
  dispatch half): peels off at most one `Unique`/`Shared`/`SyncShared`
  wrapper before its own dispatch match, mirroring `resolve_receiver`
  on the sema side (`builtins/instance.rs`). Checked directly before
  writing this: cloning the unwrapped inner `Value` (the regular
  `Clone`, not `deep_clone`) is O(1) and a mutating method still
  mutates real shared storage regardless, since every collection and
  `Value::Struct` already keeps its own mutable state behind its own
  `Rc<RefCell<...>>`; the clone only shares that inner `Rc`, it never
  duplicates the storage itself.

**Tests:** the four new fixtures under `ok_format_spec_extended_*` and
`ok_format_spec_numeric_base_*` / `err_format_spec_*` exercise all of
this end to end. No unit tests for this function specifically, same
precedent the original precision-only version of this feature already
set (fixture-tested only).

### `interpreter/eval/user_ops.rs`

**What it does:** The interpreter-aware comparison, clone and hash used wherever
a hand-written `impl PartialEq`, `PartialOrd`, `Ord`, `Hash` or `Clone` may be
involved. `Value::equals`, `partial_cmp`, `deep_clone` and `compute_hash` take no
interpreter, so none of them can call a user's method; this module is the route
back into it.

**Decisions:**
- `user_trait_fn` finds an impl's method for a struct or enum value.
  `values_equal` and `values_cmp` call it first, then recurse through derived
  structs, tuples, enum payloads and `Unique`; any other value uses the
  structural `Value` method.
- `may_have_user_ops` is the guard: only a struct, enum, tuple or `Unique`
  operand takes the slow path, so integers, strings and the rest keep the old
  fast path.
- `user_comparison` serves the binary operators (the impl's own `eq`, `ne`,
  `lt`, `le`, `gt` and `ge`, so an override is honored; a derived struct field by
  field). `contains_value`, `dict_position` and `dict_op_user` serve list, queue,
  stack and inline-list `contains` and the dictionary methods and indexing.
- `iterator_next` finds the `next` of the `Iterator` impl a struct or an enum has, for a
  `for` loop (S5b); a built-in value has none, since an impl of `Iterator` for one is
  `TYPE-129`.
- `values_clone` and `hash_value` do the same for a derived `Clone` and a derived
  `Hash`. `mix_into_hasher` folds one hash into a `Hasher` (rotate, xor,
  multiply), so hashing is order-sensitive. A derived struct folds its type name,
  then each field name and value; a tuple its length and elements; an enum its
  type name, variant name and payload; every other value folds
  `Value::compute_hash`. Raw hash values are not a contract.

**Tests:** `tests/prelude_traits.rs` (95 tests) and the fixtures
`ok_prelude_impl_*` and `err_prelude_impl_supertraits_isolated`. Mutation-checked,
see `ubel_stratum_rd.md`.

### `interpreter/eval/display.rs`

**What it does:** Applies a hand-written `impl Display` wherever the runtime turns a value
into text. `Value`'s own formatting (`Display`, `debug_string`) takes no interpreter and
cannot call a user's `to_string`, so this module replaces, before the existing formatter
runs, every value whose type has an impl by the string its `to_string` returns. A string
prints as its own text, so the output keeps the shape it always had.

**Decisions:**
- `display_value` and `display_args` are the entry points. They do nothing while
  `has_user_display` is false (set when an `impl Display` is registered), so a program
  without one formats exactly as before.
- `subst_display` finds the impl through `user_trait_fn`, calls it with `call_method`, and
  otherwise walks the value: a struct's fields, an enum's tuple or struct payload, a tuple,
  a list, a stack, a queue, an inline list, a dictionary (keys and values), `Unique`,
  `Shared` and `SyncShared`. It returns `None` when nothing below changed, so an unchanged
  value is never copied, and stops at a fixed depth so a cyclic value is left as it is.
- It is called from the output builtins (`println`, `print`, `log`, `to_string`, `assert`,
  `panic`, gated by name in `call_function`) and from interpolation holes. `{x:?}` skips it.
- `Value`'s formatting now prints a struct's fields through `ordered_fields`: declaration
  order from `field_order`, the written order for an anonymous object, sorted by name for an
  enum's struct variant. The hash map's own order was random.
- The scalar types satisfy `Display` natively: `to_string` is a method of each, handled in
  `eval_method_call` and `native_prelude_method` (so a bound and a qualified call both work).

**Tests:** `crates/rd_parser/tests/display.rs` (39 tests) and the fixtures
`ok_print_order_isolated`, `ok_display_isolated`, `ok_display_combined`,
`err_display_isolated` and `err_display_combined`. Mutation-checked, see
`ubel_stratum_rd.md`.

### `interpreter/eval/stmt.rs`, `for` loops

**What it does:** Runs `for binding in iterable { body }`. The iterable is evaluated, its
`Unique`, `Shared` and `SyncShared` wrappers are removed, and the loop then takes one of two
routes.

**Decisions:**
- A struct or an enum with an `impl Iterator<T>` (found by `iterator_next`) is walked lazily:
  `next` is called until it returns `null`, each item is bound in a fresh scope, and `break`,
  `continue` and a `return` from the body keep their meaning. The call is made on the value
  itself, so a struct (which is shared) is advanced in place and a later loop resumes where
  this one stopped. Nothing is copied, so no `Clone` is needed.
- Every other value goes through `value_to_iter_vec`, which makes a snapshot: a `List` or
  array, a tuple, a string (chars), a `Pool` (occupied slots), an `InlineList`, a `Queue`
  (front to back), a `Stack` (bottom to top, the order it prints in) and a `Dictionary` (a
  `(key, value)` tuple per entry, in insertion order). Changing the collection inside the
  loop does not change what the loop visits. A range is a `List` by the time it gets here.
- Sema rejects a `for` over anything else (`TYPE-135`), so the panic at the end of
  `value_to_iter_vec` is for a value sema could not see.

**Tests:** `crates/rd_parser/tests/iterator.rs` (53 tests) and the fixtures
`ok_iterator_isolated`, `ok_iterator_combined`, `err_iterator_isolated`,
`err_iterator_combined`, `ok_iterate_builtin_isolated` and `err_iterate_builtin_isolated`.
Mutation-checked, see `ubel_stratum_rd.md`.

### `builtins/instance.rs`

**What it does:** The canonical registry for every builtin instance
method: which names exist per collection kind, their return shape and
arity, which are HIGH-tier only, and `resolve_receiver`, which strips
tier wrappers off a receiver type before matching it against a kind.

**Decisions:**
- (MEMORY_MODEL.md §9's Open Decision #5, method-dispatch half)
  `resolve_receiver` now also peels off at most one `Unique`/`Shared`/
  `SyncShared` wrapper first, before its existing tier-wrap match.
  Kept as a separate step ahead of the `wrap`/`bare` match rather than
  folded into it: `ReceiverWrap` exists specifically to remember which
  *tier* wrap to reapply to an allocating method's result
  (`method_return_type` in `type_infer.rs`); ownership doesn't need
  that, nothing a builtin instance method returns needs `Unique`/
  `Shared`/`SyncShared` re-applied, only whatever tier the receiver
  already had.
- New `is_builtin_instance_method_name`, a name-only check across all
  nine `ReceiverKind`s' own `METHOD_NAMES`, added specifically for
  `sema/move_facts.rs` to consult (see that module's own entry below);
  it has no type information available to know which kind a given call
  site's receiver actually is, so this is deliberately name-based, not
  kind-specific.

### `sema/move_facts.rs`

**Decisions:**
- (MEMORY_MODEL.md §9's Open Decision #5, method-dispatch half) Once
  `resolve_receiver`/`eval_method_call` made
  `Unique<List<int>>.push(5)` legal, the walker's previous blanket "a
  method-call receiver is a move of its receiver" rule would have made
  the type nearly unusable: every call after the first on the same
  value would have been flagged as a use-after-move. New third opacity
  rule in `MoveExprWalker::visit_expr`: a call whose callee is a known
  builtin instance method name (`instance::is_builtin_instance_method_
  name`) no longer visits its own receiver as a bare use, while still
  walking the receiver normally when it is not a bare identifier (a
  move could be buried deeper inside it) and always walking every arg.
  Name-based, not type-based, same restraint `is_unique_new_call`
  already uses elsewhere in this file. Confirmed empirically, not just
  theorized, that the resulting name-collision gap is a real one, not
  a rare edge case: a hand-built `Counter` struct with its own
  `get(self)` method, wrapped in `Unique`, was silently exempted from
  move-checking too, purely because `get` also happens to be a real
  `List`/`Dictionary`/`Pool` method name. Left as is, real follow-up
  once the language is more mature, direct instruction rather than
  something to silently paper over now.

### `ast/visitor.rs`

- `visit_static_decl` / `walk_static_decl` added for `Item::Static`; the
  walker visits the initializer expression.
- `walk_arg_kind` bumped from private to `pub(crate)` so
  `sema/move_facts.rs` could call the exact same two-line arg-walking
  logic `ast::visitor::walk_expr`'s own `Call` handling already uses,
  rather than a second copy of it living in a different module.

### `lexer/logos_lexer.rs`

**What it does:** The actual token generator, a `logos`-derived enum
(`LogosToken`) mapped onto the public `TokenType` the rest of the
compiler sees.

**Decisions:**
- New `#[token("#")] Hash` variant, modeled directly on the adjacent
  `At` (`@`) token. `#` was not a lexable character in this language
  at all before this delivery. Needed for the alternate-form flag in
  a format spec (docs/PRINT_FORMAT_RULES.md §4).
- (this delivery) `handle_logos_token` and the old `tokenize()` outer
  loop were merged into one new primitive, `next_token`, which
  produces exactly one real token per call (or `None` at true end of
  input) instead of dispatch logic that only ever ran from inside
  `tokenize()`'s own loop. `tokenize()` is now just `next_token()`
  called in a loop until exhausted, plus the trailing `Eof`. The
  actual reason for the split: `lexer/string_parser.rs`'s
  interpolation-hole scanner now drives this exact primitive directly
  on a fresh `LogosLexer` instance, so a hole's closing brace is found
  by tracking real tokens instead of a second, separate raw-byte scan.
  One dispatch path, used both ways, instead of two that could drift
  apart.
- (this delivery) Added `take_lexical_errors`, a `pub(crate)`
  passthrough to the lexer's own `ErrorManager`, so a caller driving
  `next_token()` directly (rather than going through `tokenize()`'s
  `Result`) can still learn whether anything failed.

### `lexer/string_parser.rs`

**What it does:** Parses interpolated (`$"..."`), verbatim (`@"..."`),
and interpolated-verbatim (`$@"..."`) string literals: the outer
text/hole alternation, escape sequences, and each interpolation hole's
own token vector.

**Decisions:**
- (this delivery) `parse_interpolation_expr` (finds a hole's closing
  `}`) no longer counts raw `{`/`}` bytes to find the boundary. It
  drives a fresh `LogosLexer` over the rest of the file one token at a
  time (via the new `next_token` primitive, see `lexer/logos_lexer.rs`
  above) and tracks depth using genuine `LeftBrace`/`RightBrace`
  TOKENS. Anything already living inside a nested string, char
  literal, or comment is consumed atomically by the same dispatch used
  everywhere else, including recursively for a nested `$"..."`, so it
  can never be mistaken for a hole boundary the way a raw byte scan
  would. See "Fixes and Problems" below for the bug this replaces.
- (this delivery) A hole's own `Vec<Token>` still ends with a synthetic
  `Eof`, matching what the old two-phase approach (calling `tokenize()`
  on an isolated substring) produced. This isn't cosmetic:
  `rd_parser::Cursor::peek_token` clamps its index access on the
  explicit assumption that every token slice handed to it ends with
  `Eof` (`tokens[pos.min(len - 1)]`), so a hole's tokens without one
  would misbehave the moment a real `Parser` consumed them (see
  `crates/rd_parser/src/parsers/parse_expr.rs`'s `parse_interp`), even
  though nothing in this crate's own tests would catch it.

### `lexer/token.rs`

**What it does:** The public `TokenType` enum every other crate sees,
plus its `Display` impl (used for "expected X, found Y" parser error
messages).

**Decisions:**
- `Static` added next to `Const` in the enum and the `Display` impl, and
  to the `KEYWORDS` phf map and `LogosToken` (`logos_lexer.rs`). `static`
  is now a reserved word; no existing fixture or example used it as an
  identifier.
- `Hash` added alongside `At` in both the enum and the `Display` impl
  (`write!(f, "#")`), completing the new token from `logos_lexer.rs`
  above. `cargo build` catches a missing enum variant everywhere a
  `match` isn't already using a wildcard arm; it does not catch a
  missing `Display` arm on its own (that one only fails to render
  correctly, it doesn't fail to compile), so it was checked directly
  rather than assumed covered by the exhaustiveness check that did
  cover everything else.

### `ast/literals.rs`

**What it does:** Literal AST nodes, including `FormatSpec`.

**Decisions:**
- `FormatSpec` gained `fill`, `sign_plus`, `alternate`, `zero_pad`, and
  `base` (a new `NumericBase` enum: `Hex`/`HexUpper`/`Octal`/`Binary`),
  completing docs/PRINT_FORMAT_RULES.md §4's four remaining items
  (fill character, sign forcing, the alternate form and zero-padding,
  and numeric bases). `fill` is `Option<char>` but only ever
  meaningful alongside `align`. The parser (`rd_parser`'s
  `parse_format_spec`) never produces one without the other, so
  nothing downstream needs to separately guard against that
  combination.

### `interpreter/eval/mod.rs`

**What it does:** The `Interpreter` struct and its top-level program
registration: function and method tables, the struct-derive table, and
the driver loop that walks the parsed program before execution starts.

**Decisions:**
- New `int_literal_types: HashMap<Span, IntSuffix>` field and
  `set_int_literal_types` setter. The interpreter has no static types, so
  sema's `SemaContext::int_literal_types` is the only way it learns that
  the `5` in `let x: u8 = 5` is a `u8`. It defaults to empty, which keeps
  every literal a plain `int`, the behavior of the interpreter's own unit
  tests that skip sema. Any driver that runs a program after sema must
  call the setter before `run_program`: `ubel run`, the `pipeline` and
  `diagnose` examples, and the wasm playground do.
- `eval/pattern.rs` takes `PatternTables { enums, aliases }` (a `Copy`
  pair of references) instead of a bare enum table, so a struct pattern or
  an enum path pattern written with an alias (`P { x, y }`, `C.Red`) is
  compared against the real type name through `canonical_type`.
- `match_literal` (`eval/pattern.rs`) compares an unsuffixed integer
  literal pattern against every sized-integer variant through `i128`, so
  `match byte { 255 => .. }` works on a `u8`.
- Traits: `trait_names`, `trait_method_table` (`(type, trait)` to method to
  function) and `trait_call_sites` (callee span to trait, from sema, set with
  `set_trait_call_sites`). `register_trait_impl_methods` registers an impl's
  methods and the trait's defaults it does not override into both the
  per-trait table and, with `or_insert`, the flat `method_table`, so an
  inherent method wins in either order. A call in `trait_call_sites`, and a
  written `Trait.m(value)`, dispatch through the per-trait table. Aliases and
  trait defaults are collected before the main registration loop, so
  declaration order does not matter, and `extend P` on an alias extends the
  real struct.
- New `type_aliases: HashMap<String, String>` (alias name to the struct or
  enum name it stands for; only aliases whose target is a named type) and
  `canonical_type`, which follows it with a hop limit (sema rejects a
  cycle; the limit only guards sema-less unit tests). It is applied where a
  value is BUILT or a name is DISPATCHED on (a struct literal, an enum
  variant of every payload shape, a static call, a method-table lookup), so
  values carry the real type name and a method written on `Point` finds a
  value built as `P { .. }`. It returns the name unchanged without
  allocating when the table is empty.
- `eval_method_call` dispatches a `Value::Enum` through the same
  `method_table` as a struct (no derives, so no `.clone()` pseudo-method),
  and when a struct has no method of the called name but has a field of
  that name holding a function, calls the field. A method wins over a
  field, matching sema.
- New `statics: HashMap<String, Value>` field for `static` items. It is
  deliberately NOT part of `env`: `call_function` replaces `self.env` with a
  clone of the function's closure for every call (and `Environment::
  snapshot` is a plain clone), so a global kept in a scope is copied in,
  assigned to, and discarded when the call returns, and no other function
  ever sees the change. `lookup` consults `env` first and then `statics`;
  `write_lvalue` (`eval/expr.rs`) does `env.set`, then the static slot, and
  defines a new local only if the name is neither. That order is what makes
  a local or a parameter shadow a static. Heap values are shared by
  reference as elsewhere, so `STATE.hits += 1` and `LIST.push(x)` need no
  special handling, and a lambda needs none either since it never captured
  the static in the first place.
- The startup retry loop that evaluates constants now carries
  `(name, value expr, is_static)` triples, so a static can refer to a
  constant or to another static declared later in the file, and a cycle is
  reported as `initializing static`/`constant` with the name. Constants
  still go to `env` (and are backfilled into every closure); statics go to
  `statics`, which needs no backfill. The `ConstDecl` import is gone since
  the loop no longer holds one.
- `register_fn`/`register_method` now build their `params: Vec<String>`
  list with `enumerate()` and a synthesized `$discardN` name for each
  `ParamKind::Discard` slot, instead of dropping it. That list is later
  zipped positionally against real call arguments, so dropping a slot
  would shift every later argument onto the wrong parameter name. The
  `$` prefix cannot collide with a real identifier, since identifiers
  cannot start with `$`.
- New `struct_field_order: HashMap<String, Rc<Vec<String>>>`, built in
  the same pre-declare pass as `struct_derives`, from the same
  `StructDecl` walk. Re-derives an already-available fact (field
  declaration order) rather than reading back through sema's own
  `struct_fields` table, which is `DefId`-keyed and not otherwise
  shared with the interpreter. See `Value::Struct::field_order`'s own
  doc comment (`interpreter/value.rs`) for why this matters for
  `partial_cmp`/`compute_hash` specifically.

### `error_management/errors/naming/mod.rs`, `tier/mod.rs`, `parse/mod.rs`

**What it does:** `NameError` (NAME-0xx), `TierError` (TIER-0xx) and
`ParseError`/`ParseContext` (PARSE-0xx).

**Decisions (`static` items):**
- `NameError::StaticInConst` (`NAME-008`): an identifier inside a `const`
  initializer resolved to a `static`.
- `TierError::StaticAccessOutsideHigh` (`TIER-015`): a `static` was read or
  written from a `@tier(mid)` or `@tier(low)` function. TIER-007 stays
  retired; 015 is the next free code after 014.
- No new `ParseError` variant. A tier annotation on a `const` or a wrong
  one on a `static` reuses `IllegalInContext` (`PARSE-004`), which already
  exists for "valid token, illegal here". `ParseContext::StaticDecl`
  ("static declaration") was added for `PARSE-001` raised inside
  `parse_static_decl`.

### `error_management/errors/types/mod.rs`

**What it does:** `TypeError`, errors from ordinary type inference and
type checking (TYPE-1xx range).

**Decisions:**
- `TypeError::NotATrait` (`TYPE-122`), `TraitMethodMissing` (`TYPE-123`),
  `UnknownTraitMethod` (`TYPE-124`), `TraitMethodSignatureMismatch`
  (`TYPE-125`), `UnsatisfiedBound` (`TYPE-126`), `AmbiguousTraitMethod`
  (`TYPE-127`), `OverlappingImpl` (`TYPE-128`), `UnsupportedTraitFeature`
  (`TYPE-129`) and `MethodOnUnboundedParam` (`TYPE-130`): see
  `docs/DIAGNOSTICS_RULES.md`.
- `TypeError::TypeAliasCycle` (`TYPE-121`): a `type` alias that refers to
  itself, directly or through others.
- `TypeError::IntLiteralOutOfRange` (TYPE-120) gained `negative` and
  `inferred`: `raw` is always the magnitude, `negative` says the literal
  sat directly under unary `-`, and `inferred` marks an unsuffixed
  literal whose context picked the type (the message then does not
  repeat a suffix after the digits).
- `TypeError::DeriveRequiresOther` (TYPE-117) and `TypeError::
  TypeNotOrderable` (TYPE-118), both new this delivery. See
  `sema/type_infer.rs` above for what triggers each. Kept as two
  separate variants from `UnknownDeriveTrait` (TYPE-116) on purpose:
  neither an incomplete-but-valid derive request nor a real orderability
  failure is "unknown" in the sense that variant's own doc comment
  means.
- `TypeError::AlternateFormatWithoutBase` (TYPE-119): `#` in a format
  spec with no trailing base. Kept separate from `InvalidFormatSpec`
  (TYPE-115) for the same reason as the two above: this isn't `value`
  having the wrong type, it's the spec itself missing a piece it
  depends on.

### `builtins/instance/linqerizer_methods.rs`

**What it does:** Instance methods on `Value::Linqerizer`: `.order_by()`,
`.group_by()`, `.select()`, `.where()`, and the rest of the lazy pipeline.

**Decisions:**
- Retired this file's own private `compare_values` (`Int`/`Float`/
  `Double`/`Str`/`Bool` only) in favor of calling `Value::partial_cmp`
  directly from `.order_by()`/`.order_by_desc()`'s `materialize` step,
  the same single-source-of-truth relationship every other comparison
  in the interpreter already has with `Value::equals`. A struct with a
  derived ordering now sorts correctly through `.order_by()` too, as a
  direct consequence of reusing the general implementation rather than
  something built specifically for this call site.

## CI and Workflows

- `.github/workflows/ci-check.yml`, "Ubel Stratum, Fast Compile Check":
  runs on every push and pull request to `master`/`main`.
- `.github/workflows/pipeline-dashboard.yml`: builds the full
  tokenize, parse, sema, interpret diagnostic report plus benchmarks
  for every fixture in `tests/fixtures`, the mdBook docs site and the
  wasm playground, and publishes all of them as one static site on
  Cloudflare Pages. Kept separate from `ci-check.yml` since the
  benchmark step is slow and this produces a deployable artifact rather
  than a pass/fail gate.
  The dashboard report is split on purpose. Cloudflare Pages rejects
  any single file over 25 MiB, and the original single `report.json`,
  which embedded every fixture's token, parse and sema dumps, reached
  43.3 MiB (about half of it the identical prelude AST repeated in the
  PARSE dump of every fixture) and failed the deploy.
  `scripts/build_dashboard_report.py` now writes `report.json` as an
  index (stage counts, benchmarks, one summary per fixture) plus one
  `fixtures/<name>.json` per fixture, which the dashboard fetches when
  that fixture is opened. A section over 2,000,000 characters is
  truncated with a marker, and the script exits non-zero if any file it
  writes passes 20 MiB, so a size failure shows up in the build step
  instead of the deploy. `diagnose.rs` leaves the prelude items out of
  its PARSE dump, which removes about 100 KB of identical output from
  every fixture.
  The benchmark step cost grows with the fixture count, because
  `bench_fixtures` in `crates/rd_parser/benches/pipeline_bench.rs`
  registers one criterion benchmark per fixture. With criterion's default
  timing (3 s warm-up, 5 s measurement) a fixture took about 14 s when
  measured locally, so at 245 fixtures every push run reached the 30
  minute job limit and was cancelled, while the runs that looked green
  were manual dispatches with `run_benchmarks` set to `false`. The
  fixtures group now uses 10 samples, a 100 ms warm-up, a 300 ms
  measurement and 10,000 resamples (about 1 s per fixture), and the whole
  suite finishes in about five and a half minutes. Estimates from the
  short window are less precise than from a full-length run, so a small
  difference between two runs is noise.
- `.github/workflows/run-replacements.yml`: applies a `.mdix/replacements`
  bundle to the repo, dry run only unless manually dispatched with
  `dry_run: false`.

## Fixes and Problems

### `sema/name_resolution.rs`

- `resolve_param`'s catch-all arm was written with only the `self`
  family of `ParamKind` variants in mind: anything that was not
  `Named` fell into a check for `NameError::SelfOutsideMethod`. Once
  `ParamKind::Discard` was added, a `_: Type` parameter on a plain free
  function incorrectly triggered that error. Fixed by giving `Discard`
  its own arm ahead of the `self`-family catch-all.

### `sema/name_resolution.rs` (assignment to a constant)

- Nothing stopped `LIMIT = 6` on a global `const`. Added
  `NameError::AssignToConst` (`NAME-007`). Checked against the
  scope-resolved definition's kind rather than the bare name, so a local
  `let` that shadows a constant's name stays assignable.

### `sema/type_infer.rs`

- A `type` alias became a nominal `Named` type of its own, so `let a: Score
  = 5` with `type Score = int` was `TYPE-101` and `Score` and `int` did not
  unify in either direction (generic aliases were broken the same way).
  Aliases are now expanded to their targets, see "Decisions (type
  aliases, ...)" above and `docs/PARKED_IDEAS.md`, "Taking down the
  confirmed bugs".
- An unknown method on an enum value fell through unchecked unless the
  enum had an `extend` block, and a method declared in an `extend` block
  on an enum passed sema but panicked in the interpreter, which dispatched
  user methods on structs only. Both fixed together, so the two sides agree.
- Calling a function-typed struct field (`c.cb(4)`) was `NoSuchMethod`
  because the `Call` arm only consulted `struct_methods` for a `Field`
  callee. A field of that name is now called, after a method of that name.
- `structurally_compatible` invented `Span::at(0)` for every nested
  mismatch (six sites), so a diagnostic about `List<int>` against
  `List<string>` pointed at the top of the file.
- `Color.nothing()` reported `UnknownVariant` twice, once from the callee
  `Field` arm and once from the `Call` arm.
- `binop_result`'s orderable list covered `int`, `float`, `double` and
  `string` only, so `a < b` on two `u32` (or `i64`, `u8`, `f32`, and so
  on) was `TYPE-118` even though the interpreter's sized-integer
  comparison handles every ordering operator. The sized integers and
  `f32`/`f64` are now in the list.
- Three separate signature-collection call sites used
  `ParamKind::Named { ty, .. } => ty.map(...), _ => None` with
  `filter_map`, which silently dropped a `Discard` parameter's declared
  type from the function's computed signature entirely, not merely its
  name. This meant the parameter's type was never checked against call
  sites and the effective arity used for type checking was one short
  per discarded parameter. Fixed by matching `Named` and `Discard`
  together, since both contribute a real type to the signature; only
  `self` variants are correctly excluded.
- (this delivery) First pass at `binop_result`'s new orderability check
  flagged `SemaType::Unknown`, a genuinely not-yet-resolved type
  variable, not a known-bad one, as "not orderable". This fired for
  real inside a `Linqerizer` lambda body (`ok_linqerizer_group_by.ubl`'s
  `.where(fn(i) i.name.len() > 5)`): the lambda parameter's type is
  still pending unification with the pipeline's element type at the
  point that particular `>` gets visited, so `self.apply(lhs)` resolved
  to `Unknown` rather than the `Int` it would settle on moments later.
  Not caught by writing the check, caught by running the full fixture
  sweep afterward and finding this one `ok_` fixture had regressed to a
  sema failure it shouldn't have had. Fixed by treating
  `SemaType::Unknown` as orderable. "Don't know yet" isn't "known to
  be wrong", and no other check in this file treats `Unknown` as a
  positive finding of its own either.
- `Dictionary<K, V>` was missing from `structurally_compatible`, so an
  annotated dictionary failed against `Dictionary<?T, ?T>`. Key and
  value arguments are now unified. Same bug class as `Set`/`Queue`/
  `Stack`.
- An unknown method on a struct reported both `NoSuchField` and
  `NoSuchMethod`. The `Call` arm sets `callee_field_pending` before
  pre-inferring a `Field` callee and the `Field` arm takes it first
  thing, so the flag applies to that node only.
- (MEMORY_MODEL.md §9, Open Decision #5, user-struct half) The
  struct-instance-method branch of the call arm only matched a bare
  `SemaType::Named` receiver, so `Unique<T>`/`Shared<T>`/`SyncShared<T>`
  wrapping a user struct fell through to `NoSuchMethod` even though the
  method existed. `instance::resolve_receiver` already peels these
  wrappers but returns `None` for a user struct, discarding the peeled
  type, so it could not be reused. Fixed by peeling one wrapper locally
  before the `Named` check; the wrapper is deliberately not reapplied
  to the return type, matching `resolve_receiver`'s own documented
  decision. Sema only: `eval_method_call` already peeled all three for
  every receiver.
- (this delivery) `.clone()` dispatch needed fixing twice, not once,
  both found by actually running the new
  `ok_derive_ord_and_clone_isolated.ubl` fixture rather than by
  inspection alone:
  - First: `ExprKind::Field`'s own `is_method` check (used to decide
    whether a name that isn't a real field might still be a method,
    before reporting `NoSuchField`) didn't know about derive-gated
    pseudo-methods at all, so `original.clone()` failed with
    `NoSuchField` before the `Call` arm's own instance-method dispatch,
    which *did* already know about `Clone`, ever got a chance to
    run. `.clone()`'s callee gets pre-inferred as a bare `Field`
    expression first, the same pre-inference this file's comments
    already note happens for `boxed.unwrap()`.
  - Second, once the first fix was in place: a plain `field == "clone"`
    comparison failed to compile. This function matches on `&expr.kind`
    (a reference), so under Rust's default binding modes `field` binds
    as `&&str`, not `&str`. Every other `field == "..."` comparison in
    this file lives inside a *different* pattern (`if let
    ExprKind::Field { .. } = callee.kind`, matching an owned, `Copy`
    value), which is why the existing code never needed the extra
    deref. Fixed with `*field == "clone"`.

### `interpreter/eval/mod.rs`

- Global `const` items were name-resolved and type-checked but never
  evaluated, so any read from a function body panicked with `undefined
  name`. `run_program` now evaluates them after the first closure
  backfill, so an initializer can call a top-level function, retrying
  constants that hit an undefined name until a pass makes no progress
  (sema accepts a constant that refers to one declared later in the
  file), then backfills every function's closure a second time so all of
  them see the constants. A constant cycle is reported at startup.

- `register_fn` and `register_method` built their parameter name list
  with `filter_map`, dropping `Discard` slots the same way the
  `type_infer.rs` sites did. Since that list is zipped positionally
  against call arguments at call time, a dropped slot shifted every
  later argument onto the wrong parameter name, silently binding the
  wrong value. Fixed with a synthesized per-position placeholder name
  instead of dropping the slot; see the Decisions note above.

### `tests/string_interpolation_test.rs`

- This file, along with three siblings, sat in a root-level `tests/`
  directory with no package of its own, so `cargo test --workspace`
  never ran any of it (housekeeping item on the roadmap). Moving
  `basic_tokens_test.rs`, `comment_test.rs`, and `error_recovery_test.rs`
  into `crates/core/tests/` (where Cargo auto-discovers them as real
  integration tests) needed no code changes at all, confirmed by running
  them, not assumed. This file needed a real fix: `InterpolationPart::
  Expr` used to hold the hole's raw source text (`String`) and at some
  point since these tests were written became a pre-tokenized
  `Vec<Token>` instead, so every assertion comparing a hole's contents
  against a source string no longer compiled. Rewrote every affected
  assertion to check actual token kinds instead, verified empirically
  against the real lexer output for each case (including the nested-
  braces case, `arr[{idx}]`, confirmed still handled correctly by the
  existing brace-depth counting) rather than guessed.
- Two more root-level test files turned up during the same housekeeping
  pass, neither in the roadmap's original list of four, handled
  differently on purpose rather than uniformly: `tests/lexer/
  keywords_test.rs` was confirmed (via `diff`, not assumed) to be a
  strict subset of `basic_tokens_test.rs` with zero unique coverage, so
  it was deleted rather than also wired in. `tests/sema/
  name_resolution_tests.rs` references `ubel_stratum::parser` and
  `SemaType::contains_arena_ref`, neither of which exist anymore (looks
  like it predates the parser's extraction into its own crate), a real
  port, not a wiring job, so it was left alone rather than either fixed
  unasked or deleted outright.

### `lexer/string_parser.rs`

- `parse_interpolation_expr` found a hole's closing `}` by counting raw
  `{`/`}` bytes with no awareness of strings, char literals, or
  comments. This happened to come out right whenever whatever was
  nested inside had internally balanced braces (a plain nested string,
  even a nested `$"..."`), which is why the language appeared to
  already "support" nested strings in holes. It broke specifically when
  something nested contained a genuinely unbalanced brace character,
  which is ordinary: a string like `"missing an { arg"`, a comment
  mentioning a brace, a char literal `'{'`. Confirmed empirically with a
  throwaway probe against the real lexer before choosing a fix, not
  assumed from reading the code; the doc note this replaces
  (docs/PRINT_FORMAT_RULES.md's old §8) had slightly mischaracterized
  the trigger as "any nested string", not specifically an unbalanced
  one. Three fix options were presented to Abdulhamid: patch the raw
  scanner to be string/comment-aware by hand, drive the real lexer
  incrementally, or bulk-tokenize-and-walk. The incremental,
  token-driven option was chosen for architectural correctness (no
  duplicated string/comment logic to drift out of sync later) over the
  smaller diff either of the other two would have been. See
  `lexer/logos_lexer.rs`'s `next_token` above for the primitive this is
  built on.
- Caught during this delivery's own fixture sweep, not before: the
  first pass at the fix dropped each hole's trailing `Eof` token, since
  the new `next_token` primitive deliberately never produces one (only
  `tokenize()`'s own wrapper does). `rd_parser::Cursor` depends on that
  `Eof` being present (see the Decisions note above); every relocated
  `string_interpolation_test.rs` assertion that checked a hole's exact
  token list failed with an extra-token mismatch until it was added
  back explicitly.

### `lexer/logos_lexer.rs`

- `handle_error`'s span used `span_range.start`/`span_range.end`
  directly instead of the `abs_start`-based computation the ordinary-
  token path already used. `span_range` comes from
  `self.logos_lex.span()`, which is relative to whichever slice
  `self.logos_lex` currently wraps, not to the whole file, once at
  least one string or comment earlier in the file has caused a rebase
  (`self.logos_lex = LogosToken::lexer(&self.input[pos..])`). This is
  the exact same bug already found and fixed for the normal-token path
  (see that fix's own comment, still in the code); it had just never
  been mirrored into the "unexpected character" error path. Found and
  fixed while restructuring this function for the `next_token` split
  above, not sought out separately.

### `crates/rd_parser/examples/pipeline.rs`

- The `[SEMA-FAIL]` reporting block explicitly enumerates
  `take_name_errors`/`take_type_errors`/`take_tier_errors`/
  `take_borrow_errors`/`take_move_errors` one by one, rather than
  walking every error category generically. Adding a new category
  (`LifetimeError`) meant this script, used by both local fixture
  sweeps and `ci-check.yml`, silently printed `[SEMA-FAIL]` with no
  detail at all for any file that failed only on a lifetime error,
  found while empirically verifying `sema/lifetime_check.rs` against
  real probes, where every one of them showed a blank error list. Added
  the missing `take_lifetime_errors` loop, same shape as its siblings.
  Same class of gap `DIAGNOSTICS_RULES.md` §9's own case study already
  names as the thing that *can* still drift silently even with the
  registry discipline: a new error class not being drained by every
  place that walks `ErrorManager`'s output.

## Documentation convention: scope note

`interpreter/value.rs`, `interpreter/eval/mod.rs`, `interpreter/eval/expr.rs`,
`sema/type_infer.rs`, `error_management/errors/types/mod.rs`,
`builtins/instance/linqerizer_methods.rs`, `lexer/logos_lexer.rs`,
`lexer/token.rs`, `ast/literals.rs`, `crates/rd_parser/src/parsers/
parse_expr.rs`, and the four relocated `crates/core/tests/*.rs` files
were touched across the two deliveries this session (`@derive`, then
the print-format leftovers), so all of them got NOTICE headers, and
every line actually added or rewritten follows the style rules (no em
dashes, no first/second person), checked twice for the first delivery,
not once: a few lines were missed on the initial pass and only caught
while writing this delivery's own documentation, then fixed
retroactively rather than left standing. What did not happen: a
retroactive sweep of each file's full pre-existing comment history.
Several of these files predate DOCUMENTATION_AND_COMMENTING_GUIDELINES.md
by multiple earlier sessions and carry hundreds of pre-existing em dashes
each (`type_infer.rs` alone has well over a hundred). Rewriting all of
that was not part of either delivery's actual work and risks introducing
real bugs by touching thousands of unrelated lines under time pressure,
for a purely cosmetic gain. Same incremental principle the guidelines
file itself states for the documentation split: real, separate future
work if
wanted, not assumed, ask first.

A third, separate delivery this session (the nested-string-literal-
inside-interpolation-hole fix, roadmap housekeeping item 3(c)) touched
`lexer/string_parser.rs` and `lexer/logos_lexer.rs` again, plus
`docs/PRINT_FORMAT_RULES.md` (removing its now-resolved §8 entry).
`lexer/string_parser.rs` did not have a NOTICE header before this
delivery; one was added, matching the convention `lexer/logos_lexer.rs`
already used. Same discipline followed as the note above: no em dashes
or first/second person in anything actually added or rewritten, not a
retroactive sweep of either file's pre-existing comments.

A fourth delivery this session (Open Decision #6, docs/MEMORY_MODEL.md
§12, the last housekeeping item on the roadmap before design-only work
on outlives scoping) touched `sema/type_infer.rs` and
`sema/sema_context.rs`, plus `docs/MEMORY_MODEL.md` §12's own status
row. Same discipline again: only the lines actually written this
delivery were checked for em dashes and first/second person, not a
sweep of `type_infer.rs`'s substantial pre-existing prose elsewhere in
the same file.

A fifth delivery this session (roadmap item 4, first slice: well-
formedness checking for `[lifetime L]`/`[lifetime L where L outlives
M]`, scoped as design-only in a prior session and picked up for real
implementation after presenting depth options and getting "well-
formedness only, both areas" back) added a new file,
`sema/lifetime_check.rs`, a new error family (`error_management/
errors/lifetime/mod.rs`, `LIFETIME-0xx`), touched `sema/mod.rs` and
`error_management/error_manager.rs` to wire the new pass in, touched
`crates/rd_parser/examples/pipeline.rs` for the reporting-gap fix
above, and touched `docs/MEMORY_MODEL.md` §9 and
`docs/DIAGNOSTICS_RULES.md`'s registry. Same discipline again: checked
every line this delivery actually wrote, not a sweep of any of these
files' substantial pre-existing content.

A sixth delivery this session (MEMORY_MODEL.md §9's Open Decision #5,
method-dispatch half: does `resolve_receiver` strip `Unique`/`Shared`/
`SyncShared` to dispatch methods on the inner type) touched
`builtins/instance.rs`, `interpreter/eval/expr.rs`,
`sema/move_facts.rs`, `ast/visitor.rs` (one line, a visibility bump),
and `docs/MEMORY_MODEL.md` §9's own Open Decision #5 entry plus its
"one deliberate over-approximation" paragraph just above it, updated
rather than left stale once the over-approximation it described no
longer matched the code. Same discipline again: checked every line
this delivery actually wrote or rewrote, not a sweep of any of these
files' substantial pre-existing content.

A seventh delivery (roadmap item 7, user-struct half: method dispatch
through `Unique`/`Shared`/`SyncShared` for user-defined `extend`/`impl`
methods) touched `sema/type_infer.rs` (one branch), the module doc of
`sema/move_facts.rs` (stale, corrected to describe the by-name exemption
and the remaining user-method gap), `docs/MEMORY_MODEL.md` §9 (a stale
paragraph and Open Decision #5's row), `docs/PARKED_IDEAS.md`,
`docs/OUTLIVES_RULES.md` (header still read "Design, Not Yet Built"
after all four phases landed), and the public pages
`web/site/src/project-status.md` and `web/site/src/tier-model.md`,
which had drifted behind the outlives, `extend`/`impl` dispatch, and
sized-integer work. Same discipline again: checked every line this
delivery actually wrote or rewrote, not a sweep of pre-existing content.

An eighth delivery (the queue from the second external test session:
global `const` evaluation and `NAME-007`, the move-check exemption for
user-declared methods, nested generic `>>`, the lambda return type
diagnostic, `Dictionary` unification, and the duplicate `TYPE-103`/
`TYPE-104`) touched `sema/name_resolution.rs`, `sema/type_infer.rs`,
`sema/move_facts.rs`, `sema/move_check.rs`, `interpreter/eval/mod.rs`,
the parser's `cursor.rs`, `parse_type.rs`, `parse_expr.rs` and
`parse_stmt.rs`, plus `PARSER_RULES.md` §5.9, `DIAGNOSTICS_RULES.md`,
`GENERICS_RULES.md`, `TESTING_RULES.md`, `PARKED_IDEAS.md`,
`MEMORY_MODEL.md`, `ubel.ebnf`, both crate docs, and the public
`project-status.md`. It also corrected two statements the previous
delivery had written (the `move_facts.rs` module doc and a
`MEMORY_MODEL.md` sentence) that this delivery made stale. Same
discipline: checked every line this delivery wrote or rewrote.

A ninth delivery (the two decisions recorded as "Decided, not yet built"
after the tooling stubs: context-driven integer literal typing, then
mutable globals as `static` items) touched `sema/type_infer.rs`,
`sema/sema_context.rs`, `sema/name_resolution.rs`, `sema/tier_check.rs`,
`sema/symbol_table.rs`, the interpreter's `eval/mod.rs`, `eval/expr.rs` and
`eval/pattern.rs`, the lexer, the AST, the visitor, three error modules,
the parser's `parse_decl.rs` and sync sets, the `ubel` CLI, the examples
and wasm playground, plus `PARSER_RULES.md` section 5.7a,
`DIAGNOSTICS_RULES.md`, `TESTING_RULES.md`, `PARKED_IDEAS.md`,
`ubel.ebnf`, both crate docs and the public `project-status.md`. The
literal typing half shipped first as its own bundle; the `static` half is
cumulative on top of it. Same discipline: checked every line this delivery
wrote or rewrote for em dashes and first or second person.

A tenth delivery (taking down the four confirmed bugs, then the traits
design session next) touched `sema/type_infer.rs`, the interpreter's
`eval/mod.rs`, `eval/expr.rs` and `eval/pattern.rs`, the TypeError enum,
and added three integration test files (`type_aliases.rs`,
`member_calls.rs`, `diagnostic_spans.rs`) and twelve fixtures. It is
cumulative on top of the static-globals delivery. Every reproduction was
run and its result seen before the fix, and each test file was
mutation-checked: reverting a fix makes exactly the tests that guard it
fail. Same discipline: every line this delivery wrote or rewrote was
checked for em dashes and first or second person.

An eleventh delivery (traits slice S1a) touched `sema/type_infer.rs`,
`sema/sema_context.rs`, the interpreter's `eval/mod.rs` and `eval/expr.rs`,
the TypeError enum, the `ubel` CLI, both examples and the wasm playground
(each now passes `trait_call_sites`), and added `tests/traits.rs` and sixteen
fixtures. It is cumulative on the confirmed-bugs delivery. Same discipline:
every line it wrote was checked for em dashes and first or second person.

**Decisions (traits, slice S2a part 1):**
- `ubel_stratum_rd::prelude` holds the prelude as Ubel source (`Ordering`, `MemoryOrder`,
  `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Clone`). `parse()` calls
  `prelude::inject`, which parses it with every token span shifted past
  `PRELUDE_SPAN_START` (`Span::is_prelude`) and puts its items in front of the
  program's, leaving out any the program declares itself and everything that
  depends on it (`DEPENDS_ON`).
- Sema records the prelude traits when `collect_trait_info` sees a prelude span
  (`prelude_traits`, `prelude_defs`). `prelude_status` answers whether a type
  has one, from the table in `docs/TRAITS_DESIGN.md`; `bound_status` and
  `type_implements` use it for a prelude trait instead of `trait_impls`.
  `PRELUDE_TRAITS` carries the supertraits, and `expand_supertraits` widens the
  bounds in force inside a body (declared bounds are not widened).
- `try_prelude_method` resolves `x.eq(y)`, `x.cmp(y)` and the rest on a value
  that is not a type parameter, by calling `call_through_bounds` with the
  trait as the only bound. It runs before the user-type paths and inside the
  built-in-kind path, and yields to a method the type declares itself.
- `check_operator_bound` raises `TYPE-131` for `==`, `!=` and the ordering
  operators on a type-parameter operand without the trait.
- A hand-written impl of a prelude trait was `TYPE-129` in
  `register_trait_impls` and was skipped (S2b accepts it, see below). The interpreter runs a prelude trait's
  method natively (`native_prelude_method` in `eval/expr.rs`, reached from the
  trait call site table and from the qualified call) through `eval_binop`.

A twelfth delivery (traits slice S1b) touched `sema/type_infer.rs` and the
TypeError enum (`TYPE-130`), and added `tests/bounds.rs` (46 tests) and ten
fixtures. It is cumulative on the S1a delivery and needs no change to the
interpreter, the CLI, the examples or the wasm playground. The fixture sweep
went from 212 lexed, 204 parsed, 110 through sema, interpreter and full
pipeline to 222, 214, 114, 114 and 114, and the only changes were the ten new
files: no existing fixture changed its result. The test file was
mutation-checked: each of seven reverted fixes fails the tests that guard it
and no others of the file, and the one mutation that first failed nothing (the
span sort) led to an added test. Same discipline: every line it wrote was
checked for em dashes and first or second person.

**Decisions (traits, slice S2a part 2):**
- The prelude gains `struct Hasher` (a `u64` `state`, an associated `new()`,
  `finish()`) and `trait Hash` (`hash(self, state: Hasher) void`), both Ubel
  source in `prelude.rs`; `Hash` depends on `Hasher`, `Eq` and `PartialEq` for
  shadowing. `PRELUDE_TRAITS` gives `Hash` the supertraits `Eq` and
  `PartialEq`, matching the `@derive(Hash)` prerequisite rule.
- `register_prelude_traits` records the prelude traits in the first step of
  `collect_signatures`, before any signature is built, because an annotation
  such as `Dictionary<K, V>` needs `Hash` while its own signature is collected
  (it used to be recorded in `collect_trait_info`).
- `prelude_status` answers `Hash` like `Eq` for every kind except the floats,
  and an enum is `Hash`. `BUILTIN_TRAIT_NAMES` and its `TYPE-129` arm are gone.
- `require_dict_key` raises a `Hash` obligation with `dict_key` set. It is
  called from `builtin_constructor_type` (`Dictionary.new()`) and the
  `TypeKind::Dictionary` annotation arm, never while `alias_prepass` is set;
  `expand_alias` calls `require_dict_keys_in` on the expansion, so an alias is
  checked where it is used. The builtin-kind method branch checks the first
  argument of `set`, `get` and `contains_key` when the dictionary's key type is
  still unresolved. `report_unsatisfied` reports a dictionary key once per line
  and key type (`reported_dict_keys`).
- `native_hash_into` (`eval/expr.rs`) folds `Value::compute_hash` into the
  `Hasher`'s `state` (rotate, xor, multiply), and `Hash` joined
  `is_prelude_trait`.

A thirteenth delivery (traits slice S2a, part 1) touched `rd_parser/lib.rs`
(`parse()` injects the prelude), `lexer/token.rs` (the reserved span range),
`sema/type_infer.rs`, `interpreter/eval/expr.rs` and the TypeError enum
(`TYPE-131`), and added `rd_parser/src/prelude.rs`, `tests/prelude_traits.rs`
(40 tests), five unit tests in `prelude.rs` and nine fixtures. It is
cumulative on the S1b delivery, includes the S2 design section of
`docs/TRAITS_DESIGN.md`, and changed one S1b test and one S1b fixture that
had assumed `T: Ord` was `TYPE-129`. The fixture sweep went from 222 lexed,
214 parsed, 114 through sema, interpreter and full pipeline to 231, 223, 119,
119 and 119, and the only changes were the nine new files. Each of ten
reverted fixes fails the tests that guard it; one mutation (supertrait
expansion) first failed nothing because it reverted only one of two paths, and
was redone on the function itself. Same discipline: every line it wrote was
checked for em dashes and first or second person.

A fourteenth delivery (traits slice S2a, part 2) touched `rd_parser/src/prelude.rs`
(`Hasher`, `Hash`), `sema/type_infer.rs` and `interpreter/eval/expr.rs`, and
grew `tests/prelude_traits.rs` from 40 to 59 tests (and changed ten of the old ones to include `Hash`), the unit
tests in `prelude.rs` to seven, and `tests/fixtures` with five new files and
two edited ones (`err_bound_unsupported_combined`, `err_prelude_methods_combined`,
which had used a `Hash` bound as their unsupported example). `tests/bounds.rs`
lost one test, the `Hash` bound as `TYPE-129`. It is cumulative on part 1. The
fixture sweep went from 231 lexed, 223 parsed, 119 through sema, interpreter and
full pipeline to 236, 228, 122, 122 and 122, and the only changes were the five
new files. Each of eleven reverted fixes fails the tests that guard it. Same
discipline: every line it wrote was checked for em dashes and first or second
person.

A fifteenth delivery fixed a build failure of the wasm playground (Deploy Site)
that the thirteenth delivery caused: `PRELUDE_SPAN_START` was `1 << 40`, which
overflows the 32-bit `usize` of `wasm32`. It is now `(1u32 << 31) as usize`
(and `PRELUDE_LINE_START` is computed the same way), and a unit test in
`prelude.rs` checks that the range and every prelude token span fit in a
`u32`; with the old value that test fails. The delivery touched `lexer/token.rs`,
`rd_parser/src/prelude.rs` and three docs. The wasm playground itself still
cannot be built in the authoring sandbox (no `wasm32` target, and a dependency
that needs a newer toolchain), so the width of every constant added since the
playground last built is the thing that was checked by test instead.

**Decisions (traits, slice S2b):**
- The `TYPE-129` rejection of a hand-written impl of a prelude trait is gone from
  `register_trait_impls`; such an impl is checked like any trait impl
  (`TYPE-122` to `TYPE-125`). `@derive(X)` together with `impl X` is `TYPE-128`
  at the impl. `check_prelude_impl_supertraits` runs once `impls_registered` is
  set and reports `TYPE-132` once per impl, for the first missing supertrait in
  the `PRELUDE_TRAITS` chain.
- `prelude_status` counts a hand-written impl for a struct or enum, and answers
  `None` for a named type while impls are not registered yet, so a signature that
  names a type whose impl comes later in the file is not failed early. The
  ordering operators accept a type with `impl PartialOrd` or `impl Ord`, and an
  enum may replace its automatic `PartialEq`, `Eq` or `Hash` with an impl.
  `Obligation` has a `failed` flag so a failure found at signature time is
  reported in source order with the pending ones.
- The `Binary` arm in `eval/expr.rs` calls `Interpreter::user_comparison` before
  `eval_binop`, and `contains` on a list, queue, stack or inline list, the
  dictionary methods and dictionary indexing (read and assign) go through
  `contains_value`, `dict_position` and `dict_op_user` when the argument may carry
  a user impl. `native_prelude_method` and `order_of` take the interpreter. The
  Linqerizer's `order_by` sorts with `values_cmp` (the first error is kept) and
  `group_by` finds groups with `values_equal`.
- The rule is applied inside values: `values_equal` has an enum arm (the same
  type and variant, payloads compared through `values_equal`), and a derived
  `Hash` and a derived `Clone` call a nested field's, element's or payload's impl
  (`hash_value`, `values_clone`; both `.clone()` call sites in `eval/expr.rs` and
  `native_hash_into` use them). Probes run before this was documented showed an
  enum payload, a derived `Hash` and a derived `Clone` ignoring a nested impl, so
  `a == b` was false for two enums whose payloads were equal by their type's
  `eq`; all three are fixed here.
- Hand-written impls for built-in types, generic types and generic traits stay
  `TYPE-129` until S3. `a < b` on a derived struct with an unordered field still
  panics while `a.lt(b)` is `false`; recorded in `docs/PARKED_IDEAS.md`.

A sixteenth delivery (traits slice S2b) added `interpreter/eval/user_ops.rs` and
touched `eval/expr.rs`, `builtins/instance/linqerizer_methods.rs`,
`sema/type_infer.rs`, the TypeError enum (`TYPE-132`) and `tests/prelude_traits.rs`,
which grew from 59 to 95 tests (the two `TYPE-129` impl tests were removed). It
added seven fixtures (`ok_prelude_impl_eq_isolated`, `ok_prelude_impl_ord_isolated`,
`ok_prelude_impl_hash_clone_isolated`, `ok_prelude_impl_combined`,
`err_prelude_impl_supertraits_isolated`, `ok_prelude_impl_nested_isolated`,
`ok_prelude_impl_nested_combined`) and rewrote two (`err_prelude_handwritten_impl_isolated`,
`err_prelude_hash_combined`). The workspace has 537 passing tests. The fixture
sweep went from 236 lexed, 228 parsed and 122 through sema to 243, 235 and 128,
with 127 interpreted (`tests/fixtures/random.ubl` is a one-byte file with no
`fn main`, so the interpreter skips it), and the only changes were the new files.
Every fix was mutation-checked on the function itself: 69 mutations, 68 caught.
The first pass left 17 alive and exposed missing tests, which were added and
re-run; the one that stays alive, the bit rotation in the hash mixer, changes no
result a program can observe. Every line it wrote was checked for em dashes and
first or second person.

A seventeenth delivery fixed the Deploy Site failure "Pages only supports files
up to 25 MiB in size: results/report.json is 43.3 MiB". The cause was the prelude
that `parse()` injects: `diagnose.rs` printed the whole program with `{:#?}`, so
every fixture's PARSE section repeated about 100 KB of prelude AST, and
`build_dashboard_report.py` embedded every fixture's dumps in one `report.json`.
`diagnose.rs` now leaves prelude items out of the PARSE section and its item
count. `report.json` is an index of 55.7 KiB and each fixture's text is in
`fixtures/<name>.json`, fetched by `web/dashboard/index.html` when the fixture is
opened; a section over 2,000,000 characters is truncated with a marker and the
script exits non-zero if any file passes 20 MiB. The largest file is 844 KiB.
Twelve mutations of the script and the page are all caught. It touched
`rd_parser/examples/diagnose.rs`, `scripts/build_dashboard_report.py`,
`web/dashboard/index.html` and this document.

**Decisions (traits, slice S3a):**
- `parse_supertraits` reads `: A + B` after a trait's name and generic
  parameters, in the shape of a bound. `register_trait_supertraits` runs in
  `collect_signatures` right after `register_prelude_traits` and before any bound
  is registered. It resolves each list into `trait_supers` (`TYPE-122` for a name
  that is not a trait, a repeated name ignored) and walks the lists depth first
  for cycles (`TYPE-133`, once per cycle, at the name that closes it).
- `supertrait_closure` returns a set of traits plus everything beneath them, level
  by level, each once, and is safe on a cycle. `expand_supertraits` is that
  closure, so a bound, a trait's `Self` inside its default bodies and a call
  through a bound all see the implied traits. Declared bounds stay as written.
- `check_prelude_impl_supertraits` became `check_impl_supertraits` and reads
  `trait_supers` for every trait, not only the prelude's. It still reports one
  `TYPE-132` per impl, for the first missing trait in the closure, which for every
  prelude impl is the trait the old table named. `MissingSupertraitImpl` carries
  the supertrait as a `String` and a `derivable` flag that chooses between the
  `@derive` suggestion and an impl-only one.
- The `PRELUDE_TRAITS` table of supertraits is gone (`PRELUDE_TRAIT_NAMES` lists
  the names). The prelude source declares them, and `prelude.rs` computes what an
  item depends on for shadowing from its declaration plus `SIGNATURE_DEPS`
  (`DEPENDS_ON` is gone), so the two cannot drift apart.
- The `@derive` prerequisite check (`DeriveRequiresOther`) still reads the derive
  list. A missing link two levels up is reported at each impl that depends on it;
  both are recorded in `docs/PARKED_IDEAS.md`.

An eighteenth delivery (traits slice S3a) touched `core/src/ast/declarations.rs`
and `ast/mod.rs`, `rd_parser/src/parsers/parse_decl.rs`, `parser.rs` and
`prelude.rs`, `sema/type_infer.rs` and the TypeError enum (`TYPE-132` extended,
`TYPE-133` added). It added `tests/supertraits.rs` (65 tests), three unit tests
in `prelude.rs` (eleven in all) and four fixtures
(`ok_trait_supertrait_isolated`, `ok_trait_supertrait_combined`,
`err_trait_supertrait_missing_impl_isolated`, `err_trait_supertrait_names_combined`).
The workspace has 605 passing tests. The fixture sweep went from 243 lexed, 235
parsed and 128 through sema to 247, 239 and 130, with 129 interpreted
(`tests/fixtures/random.ubl` still has no `fn main`), and the only changes were
the new files. The mutation pass is described under `tests/supertraits.rs` in
`docs/ubel_stratum_rd.md`: 34 mutations, 32 caught, the other two changing
nothing a program can observe. Every line it wrote was checked for em dashes and
first or second person.

**Decisions (traits, slice S3b):**
- A trait applied to arguments is a `BoundRef { trait_def, args }` in sema. A
  bound written on a declaration's parameter keeps its arguments in terms of that
  declaration's `Param(i)`, and a supertrait's are in terms of the trait's own
  parameters followed by its abstract `Self` (`Param(arity)`). `current_bounds` and
  `generic_bounds` hold `BoundRef`s; `trait_super_args`, `trait_arity` and
  `trait_impl_args` record a supertrait edge's arguments, a trait's parameter count
  and an impl's arguments. `TraitInfo` gained `arity`.
- `register_decl_bounds` still validates the names early (`TYPE-122`) and records
  them with empty arguments. `fill_generic_bound_args` runs after the aliases are
  expanded: it converts each bound's and supertrait's arguments, checks the count
  (`TYPE-108`, the existing `GenericArgCountMismatch`) and reports conflicting
  bounds (`TYPE-134`). `push_generic_scope` converts the arguments again for the
  scope it builds, silently (`declared_bounds`, `discard_type_errors_since`), so an
  error is reported once.
- `supertrait_closure` substitutes as it widens: a supertrait's written arguments
  get the sub-trait's arguments and `Self` (the bounded parameter or the
  implementing type), so `T: Wide<int>` gives `Convert<int>`.
- A type has one impl of a trait, so `bound_args_status` compares an obligation's
  arguments with the impl's (or the bound in scope's) by unifying them without
  reporting (`types_agree`). That binds inference variables: a call's `U` in
  `T: Convert<U>` becomes the impl's argument as soon as the type is known
  (`require_bound_args`), and `check_obligations` makes the final comparison and
  reports `TYPE-126` with the arguments in the trait's name.
- `instantiate_trait_shape` takes the trait's arguments as well as `Self`;
  `register_trait_impls` records `trait_impl_args`, checks the count and the trait's
  own parameter bounds, and stores each method's shape instantiated with the
  arguments, so a call on a concrete type needed no new lookup. `trait_args_of`
  gives the arguments for a qualified call.
- The interpreter is unchanged: dispatch stays keyed by type and trait name, which
  is enough because a type has one impl of a trait. Several impls of one generic
  trait for one type are recorded as out of scope in `docs/PARKED_IDEAS.md`.
- `parse_generic_params` closes with `eat_generic_close` so a bound with arguments
  can end the list (`T: Convert<int>>`).

A nineteenth delivery (traits slice S3b) touched `core/src/ast/common.rs`,
`declarations.rs`, `mod.rs` and `visitor.rs`, `rd_parser/src/parser.rs`,
`parsers/parse_type.rs` and `parse_decl.rs`, `sema/type_infer.rs` and the TypeError
enum (`TYPE-134` added, `TYPE-108`, `TYPE-126` and `TYPE-128` extended). It added
`tests/generic_traits.rs` (79 tests) and four fixtures (`ok_trait_generic_isolated`,
`ok_trait_generic_combined`, `err_trait_generic_impls_isolated`,
`err_trait_generic_bounds_combined`). The workspace has 684 passing tests. The
fixture sweep went from 247 lexed, 239 parsed and 130 through sema to 251, 243 and
132, with 131 interpreted (`tests/fixtures/random.ubl` still has no `fn main`), and
the only changes were the new files. The mutation pass is described under
`tests/generic_traits.rs` in `docs/ubel_stratum_rd.md`: 41 mutations, 39 caught, the
other two changing nothing a program can observe. Every line it wrote was checked
for em dashes and first or second person.

A twentieth delivery (traits slice S3c) touched `sema/type_infer.rs` only in code:
no AST, parser or interpreter change. `MethodShape` gained `MethodGenerics { base,
own }`, a method's own parameters are scoped (`push_own_generic_scope`) after the
enclosing declaration's, `collect_method_sig` and `shape_of_sig` take that base,
every call instantiates fresh variables for them (`instantiate_method`) and raises
their bounds (`require_method_bounds`) on all four call paths, `instantiate_trait_shape`
renumbers a trait method's own parameters from zero, `shapes_match` compares their
count and bounds, `expand_alias` raises an alias's bounds, `check_bound_list` is
shared by declarations and methods, and `display_type` writes a type parameter by
name while its scope is in force. It added `tests/method_generics.rs` (66 tests),
six fixtures (`ok_alias_bound_isolated`, `err_alias_bound_isolated`,
`ok_method_generic_isolated`, `err_method_generic_isolated`,
`ok_method_generic_combined`, `err_method_generic_combined`) and changed two tests
in `tests/bounds.rs`. `err_bound_unsupported_combined` has nothing left to show and
is removed by the patch. The workspace has 750 passing tests. The fixture sweep went
from 251 lexed, 243 parsed and 132 through sema to 256, 248 and 135, with 134
interpreted (`tests/fixtures/random.ubl` still has no `fn main`). The mutation pass
is described under `tests/method_generics.rs` in `docs/ubel_stratum_rd.md`: 45
mutations, 42 caught and 3 on code that proved dead and was removed. Every line it
wrote was checked for em dashes and first or second person.

A twenty-first delivery (traits slice S3d) touched `core/src/ast/types.rs`
(`builtin_impl_key`), `interpreter/value.rs` (`Value::impl_key`),
`interpreter/eval/mod.rs`, `expr.rs` and `user_ops.rs`, `sema/symbol_table.rs`
(`DefKind::BuiltinType`), `sema/type_infer.rs` and the TypeError enum (`TYPE-128`
carries a note). Sema gives each built-in type that an `impl` or `extend` names a
definition (`builtin_target`), so the tables keyed by a definition serve it;
`runtime_impl_key`, `builtin_def_of`, `builtin_implements` and
`try_builtin_user_method` do the lookups, `prelude_status` adds hand-written impls to
the native status (`prelude_status_native`), the bound and qualified-call paths
consult them, a method that does not exist on a primitive is `TYPE-104`, and `self`
and `Self` in a built-in impl are the built-in type. The interpreter registers an
impl or `extend` under its run-time key, tries the natives and then `method_table`
for a built-in receiver, dispatches trait and qualified calls on `Value::impl_key`,
and consults user impls for built-in values once a prelude trait has been written by
hand for one. It added `tests/builtin_impls.rs` (51 tests), a unit test in
`interpreter/value.rs`, four fixtures (`ok_builtin_impl_isolated`,
`err_builtin_impl_isolated`, `ok_builtin_impl_combined`, `err_builtin_impl_combined`)
and changed two tests (`tests/traits.rs`, `tests/prelude_traits.rs`). The workspace
has 802 passing tests. The fixture sweep went from 256 lexed, 248 parsed and 135
through sema to 260, 252 and 137, with 136 interpreted. The mutation pass is described
under `tests/builtin_impls.rs` in `docs/ubel_stratum_rd.md`. Every line it wrote was
checked for em dashes and first or second person.

A twenty-second delivery (traits slice S3e) touched `ast/declarations.rs`
(`ImplBlock.generic_params`, `ExtendDecl.generic_params`),
`rd_parser/src/parsers/parse_decl.rs`, `ast/types.rs` (`builtin_impl_key`),
`interpreter/value.rs` (`Value::impl_key`), the TypeError enum
(`UnsatisfiedBound` carries `is_param`), `sema/type_infer.rs` and a new module
`sema/type_infer/impl_patterns.rs`. Sema analyses each `impl` or `extend` block for a
generic head, or with parameters, into an `ImplPattern` (`build_impl_pattern`): each
impl parameter is numbered by the argument of the head it occupies, the block's
methods stay in the head's own numbering, and what the impl asks of the arguments is
an `ImplGuard` (concrete positions and bounds) attached to its methods and to the
`(trait, head)` pair. `bound_status`, `bound_args_status`, `trait_args_of`,
`type_implements`, `prelude_status_native`, the instance, associated and built-in
method calls and `check_impl_supertraits` consult it. The five built-in generic
heads get a synthetic definition each and run-time keys in `builtin_impl_key` and
`Value::impl_key`; an impl for a user struct needed no interpreter change.
`register_trait_impls` became a per-impl function that runs in the block's scope,
`register_extend_impl_methods` rejects a second inherent definition of one method
name for a generic head or a run-time kind (`extend int` with `extend long`), and a
reported block is not read. It added `tests/generic_impls.rs` (82 tests), four
fixtures (`ok_generic_impl_isolated`, `err_generic_impl_isolated`,
`ok_generic_impl_combined`, `err_generic_impl_combined`), changed three tests
(`tests/traits.rs` twice, `tests/builtin_impls.rs`) and one fixture
(`err_builtin_impl_isolated` uses `Set` where it used `List`). The workspace has
884 passing tests. The mutation pass is described under `tests/generic_impls.rs`
in `docs/ubel_stratum_rd.md`. Every line it wrote was checked for em dashes and first
or second person.

A twenty-third delivery (traits slice S4a) touched `rd_parser/src/parsers/parse_attr.rs`
(`has_own_tier`), `rd_parser/src/parsers/parse_decl.rs`, `rd_parser/src/prelude.rs`,
`sema/tier_check.rs` (`tier_call_forbidden`) and `sema/type_infer.rs`. The tier of a method
is now the tier written for it: its own `@tier`, otherwise that of the `impl`, `extend` or
struct around it, otherwise that of a tier block around those, otherwise `HIGH`.
`has_own_tier` replaced "has no attributes", so an unrelated attribute no longer drops the
block's tier, and a tier block now reaches the methods of an `impl`, an `extend` and a
struct. `MethodShape` gained `tier`, set for every method written in source (an inherent
method of a struct, an `impl` or an `extend`, and a method an `impl Trait for Type` writes),
and `check_method_tier` applies the cross-tier rule (`TIER-005`) at the instance,
associated-function and built-in-kind call sites with the same function the by-name check
uses. A call through a bound, a trait default method call, a qualified call and a `@tier`
written on a trait item are not covered yet (slice S4b). The prelude's `Hasher` is
`@tier(low)`. It added `tests/method_tiers.rs` (46 tests), five fixtures
(`ok_method_tier_isolated`, `ok_method_tier_combined`, `err_method_tier_isolated`,
`err_method_tier_combined`, `err_method_tier_reach_isolated`) and
`docs/TRAITS_TIERS_SPEC.md`, and corrected seven fixtures whose `LOW` functions called
methods of an `extend` or `impl` block with no tier (each block is now `@tier(low)`). The
workspace has 930 passing tests in 29 suites. The fixture sweep went from 266 files to 271:
2 fail lexing, 8 fail parsing, 120 stop at sema (3 more) and 141 are clean (2 more), 140 of
them interpreted; no fixture that existed before changed stage or diagnostics after the
seven corrections. The mutation pass is described under `tests/method_tiers.rs` in
`docs/ubel_stratum_rd.md`. Every line it wrote was checked for em dashes and first or second
person.

A twenty-fourth delivery (traits slice S4b) touched `core/src/ast/declarations.rs`
(`MethodSig.attributes`, `MethodSig.tier`), `rd_parser/src/parsers/parse_decl.rs`,
`rd_parser/src/prelude.rs`, `sema/sema_context.rs` (`method_tiers`, `method_tier`),
`sema/type_infer.rs`, `sema/tier_check.rs` and `error_management/errors/tier/mod.rs`
(`TIER-016`, `TraitMethodTierMismatch`). A trait method now has a tier: its own `@tier`,
otherwise the `@tier` on the trait or on a tier block around it, otherwise `HIGH`, resolved by
the parser onto `MethodSig.tier` and `MethodDecl.tier` (a `@tier` on a default method is no
longer dropped). A call through a bound, a qualified call and a call to a default method are
checked with the cross-tier rule (`TIER-005`). An impl method has to equal its trait's tier
(`TIER-016`), and one that writes no tier takes it: sema resolves that in
`register_one_trait_impl`, keeps it in `SemaContext::method_tiers`, and the type inference
of a body and the tier pass read it through `method_tier`. The six prelude traits are
`@tier(low)`, so a hand-written impl of one is `LOW`: its body may call only `LOW` code, read
no `static` and build no collection. It added `tests/trait_tiers.rs` (47 tests), five fixtures
(`ok_trait_tier_isolated`, `ok_trait_tier_combined`, `err_trait_tier_isolated`,
`err_trait_tier_conformance_isolated`, `err_trait_tier_combined`), turned the three "not
checked yet" pins in `tests/method_tiers.rs` into checks (43 tests there now), and corrected
three fixtures and two tests that the new rules reject (`ok_bound_combined`,
`ok_prelude_impl_combined`, `ok_prelude_impl_ord_isolated`, and one test each in
`tests/bounds.rs` and `tests/prelude_traits.rs`). The workspace has 974 passing tests in 30
suites. The fixture sweep went from 271 files to 276: 2 fail lexing, 8 fail parsing, 123 stop
at sema (3 more) and 143 are clean (2 more), 142 of them interpreted; no fixture that existed
before changed result after the three corrections, and the 37 other `.ubl` files are
unchanged. The mutation pass is described under `tests/trait_tiers.rs` in
`docs/ubel_stratum_rd.md`. Every line it wrote was checked for em dashes and first or second
person.

A twenty-fifth delivery (traits slice S5a) touched `interpreter/value.rs` (`ordered_fields`),
`interpreter/eval/mod.rs` (`has_user_display` and the gate on the output builtins),
`interpreter/eval/expr.rs` (interpolation, a native `to_string` for the scalars, the order of an
anonymous object), a new `interpreter/eval/display.rs`, `sema/type_infer.rs`,
`sema/type_infer/impl_patterns.rs` and `rd_parser/src/prelude.rs`. `Display` is a prelude trait
(`@tier(low)`, `fn to_string(self) string`): a struct or enum that implements it decides how
`println`, `print`, `log`, `to_string`, `{x}` (with width and alignment) and the messages of
`assert` and `panic` show it, at any depth inside a struct, an enum payload, a tuple or a
collection; `{x:?}` stays structural and a type with no impl still prints structurally. The
scalar types satisfy it natively (`5` has `to_string`, and a bound `T: Display` takes it), an
impl for a scalar is `TYPE-128`, for a collection, an array or any other built-in type
`TYPE-129`, and `@derive(Display)` is not a derive. A struct now prints its fields in declaration
order (it printed them in a different order on each run), an anonymous object in the order
written, and an enum's struct variant sorted by name. It added `tests/display.rs` (39 tests) and
five fixtures (`ok_print_order_isolated`, `ok_display_isolated`, `ok_display_combined`,
`err_display_isolated`, `err_display_combined`). The workspace has 1013 passing tests in 31
suites. The fixture sweep went from 276 files to 281: 2 fail lexing, 8 fail parsing, 125 stop at
sema (2 more) and 146 are clean (3 more), 145 of them interpreted; no fixture that existed
before changed stage or diagnostics, the 37 other `.ubl` files are unchanged, and the one
fixture whose output differs (`ok_derive_partial_eq_combined`) printed a struct in a different
field order on each run before. The mutation pass is described under `tests/display.rs` in
`docs/ubel_stratum_rd.md`. Every line it wrote was checked for em dashes and first or second
person.

A twenty-sixth delivery (traits slice S5b) touched `interpreter/eval/stmt.rs` (the `for` loop and
`value_to_iter_vec`), `interpreter/eval/user_ops.rs` (`iterator_next`), `interpreter/eval/expr.rs`
(`unwrap_ownership` is shared), `sema/type_infer.rs` (`iteration_item`, `iterator_trait` and the
impl checks), `sema/type_infer/impl_patterns.rs`, `error_management/errors/types/mod.rs` (the new
`NotIterable` and `NotIterableKind`), `error_management/errors/mod.rs` and `rd_parser/src/prelude.rs`.
`Iterator<T>` is a generic prelude trait (`@tier(low)`, `fn next(self) T?`): a struct or enum that
implements it can be the iterable of a `for` loop, which calls `next` until it returns `null`,
lazily and advancing the value itself, so an endless iterator is stopped by `break` and a loop
after a `break` resumes. A type parameter with an `Iterator` bound can be looped over. `Queue`
(front to back), `Stack` (bottom to top) and `Dictionary` (`(key, value)` pairs in insertion
order) are now iterable. A `for` over anything that cannot be walked is the new `TYPE-135`
`NotIterable` (a scalar, an integer literal, a function, a `Linqerizer`, a struct or enum with no
impl, an unbounded type parameter) instead of a panic when the loop runs, and a loop over an
expression that already failed adds nothing (it panicked the type checker). An impl of `Iterator`
for a built-in type, and an `Iterator` over optional items, are `TYPE-129`. It added
`tests/iterator.rs` (53 tests), one prelude unit test and six fixtures
(`ok_iterator_isolated`, `ok_iterator_combined`, `err_iterator_isolated`,
`err_iterator_combined`, `ok_iterate_builtin_isolated`, `err_iterate_builtin_isolated`). The
workspace has 1067 passing tests in 32 suites. The fixture sweep covered 370 `.ubl` files on a
baseline built from the same live commit: 364 existed before, and none of them changed stage,
diagnostics, exit code or output (2 fail lexing, 8 fail parsing, 139 stop at sema and 215 are
clean and run); the six new ones behave as their headers say (on the baseline two of the `ok_` ones do not
compile and the third panics when run, and two of the `err_` ones are accepted and panic when run). The mutation pass is described under
`tests/iterator.rs` in `docs/ubel_stratum_rd.md`. Every line it wrote was checked for em dashes
and first or second person.

A twenty-seventh delivery (traits slice S5c) touched `interpreter/eval/expr.rs` (the operator,
unary and compound-assignment hooks, the explicit operator call through a bound, and the
native fallbacks), `interpreter/eval/user_ops.rs` (`user_binary`, `user_unary`,
`user_operator`), `interpreter/eval/mod.rs` (`operator_traits`, `operator_impls` and their
registration), `sema/type_infer.rs` (`operator_traits`, `operator_defs`, `operator_impls`,
`operator_site`, `operator_candidates`, native satisfaction in `bound_status`, the operator
branch of `bound_args_status`, the impl checks, one bound per right operand in
`check_bound_list` and `supertrait_closure`), `sema/type_infer/impl_patterns.rs`,
`error_management/errors/types/mod.rs` (the new `OperatorNotImplemented`, the operator trait
table and the suggestions of `OperatorNeedsBound` and `ConflictingBounds`),
`error_management/errors/mod.rs` and `rd_parser/src/prelude.rs`. The prelude gains twelve
`@tier(low)` traits: `Add`, `Sub`, `Mul`, `Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl` and
`Shr` (`Trait<Rhs, Out>`, one method each) and `Neg<Out>` and `BitNot<Out>`. A struct or enum
that implements one is what `a + b`, `a *= b`, `-a` and `~a` call, and a type has one impl per
kind of right operand, so `Vec2 * double` and `Vec2 * Vec2` coexist; a number or a string on
the left can take a struct or an enum on the right (`impl Mul<Vec2, Vec2> for double`).
Numbers keep the run time's arithmetic and satisfy the traits natively, so `T: Add<T, T>`
accepts `int`, `double` and `string`. An operator with no impl is the new `TYPE-136`
`OperatorNotImplemented`, an operator on an unbounded type parameter is `TYPE-131`, and
`a += b` is now read as `a = a + b` (sema used to treat it as a plain assignment). A crash of an
existing kind was fixed on the way: a field read of an expression that already failed to type
(`await` on a non-task, `*` on a non-reference) indexed the type table with the error sentinel
and panicked the type checker (verified on the baseline), and `peel_wrappers` did the same for
an operator on such an expression; both now stop at the sentinel, and a reported operator has
an unknown type. It added `tests/operators.rs` (68 tests), three prelude unit tests and eight fixtures
(`ok_operator_isolated`, `ok_operator_combined`, `err_operator_isolated`,
`err_operator_combined`, `ok_operator_scalar_left_isolated`,
`err_operator_scalar_left_isolated`, `ok_operator_bound_isolated`,
`err_operator_bound_isolated`). The workspace has 1138 passing tests in 33 suites (S5b had 1067 in 32), 0 failed, 0 ignored,
run in an independent fresh clone of live after the bundle was applied with the scaffold script.
A sweep of 385 `.ubl` files against a binary built before S5c found that none of the 377
files that existed before changed stage, diagnostics, exit code or output (2 fail lexing, 8 fail
parsing, 143 stop at sema, 224 are clean and run). The eight new fixtures behave as their
headers say: before S5c the four `ok_` ones do not compile, `err_operator_bound_isolated` is
accepted and runs, and the other three `err_` ones fail with `TYPE-122` for the unknown operator
trait. The mutation pass is described under `tests/operators.rs` in `docs/ubel_stratum_rd.md`.
The added lines were checked for em dashes and first or second person.

A twenty-eighth delivery (traits slice S5d) touched `sema/type_infer.rs` (`index_site`,
`expect_int_index`, `report_not_indexable`, the rewritten Index and Assign arms, native
satisfaction and `native_operator_args` for the built-in indexables, the index-trait impl rules,
and the tuple case of `structurally_compatible`; `element_type_of` is gone),
`sema/type_infer/impl_patterns.rs`, `error_management/errors/types/mod.rs` (the new
`NotIndexable`, the `Index` and `IndexSet` rows of the operator table and their messages),
`interpreter/eval/user_ops.rs` (`user_index`, `user_index_set`), `interpreter/eval/expr.rs` (the
index and index-assignment arms, a negative index on a write, the explicit `index` and
`index_set` calls through a bound, `native_index_set`) and `rd_parser/src/prelude.rs`. The
prelude gains two `@tier(low)` traits, `Index<Idx, Out>` (`index`) and `IndexSet<Idx, Val>`
(`index_set`). A struct or enum that implements them is what `a[i]` and `a[i] = v` call, a type
has one impl per kind of index (filed with the operator impls), `a[i] += v` needs both sides, and
`List`, arrays, `Dictionary` and strings satisfy the traits natively. The built-in indexables are
typed (a `Dictionary` by its key, a string gives a `char`, a tuple read by a literal gives that
item, an index has to be an `int`), what the run time cannot index or assign through is the new
`TYPE-137` `NotIndexable`, a negative index on a write counts from the end, and tuple types
unify (the unifier had no tuple case, so two identical tuple types built apart were a mismatch;
found while testing a tuple-indexed impl, verified on the baseline). It added `tests/index.rs`
(47 tests), one prelude unit test and seven fixtures (`ok_index_isolated`, `ok_index_combined`,
`err_index_isolated`, `err_index_combined`, `ok_index_builtin_isolated`,
`err_index_builtin_isolated`, `err_index_unbounded_isolated`). The workspace has 1186 passing tests in 34 suites (S5c had 1138 in 33), 0 failed, 0 ignored,
run in an independent fresh clone of live after the bundle was applied with the scaffold script.
A sweep of 392 `.ubl` files against a binary built from live before S5d found that none of the
385 files that existed before changed stage, diagnostics, exit code or output (2 fail lexing, 8
fail parsing, 147 stop at sema, 228 are clean and run). The seven new fixtures behave as their
headers say: before S5d, `err_index_builtin_isolated` and `err_index_unbounded_isolated` are
accepted, `ok_index_builtin_isolated` is accepted and panics at run time on the negative write
(index 18446744073709551615), and the other four fail in sema on the unknown index trait
(`TYPE-122`). The mutation pass is described under `tests/index.rs` in `docs/ubel_stratum_rd.md`.
The added lines were checked for em dashes and first or second person.

A twenty-ninth delivery (traits slice S6) added `dyn Trait`. `dyn Shape` and `dyn Shape<A>` are
types for a value of any type that implements the trait, written in every tier; a tier wrapper is
never written in a type, so `&dyn Shape` and `Unique<dyn Shape>` are what `LOW` code writes, and a
plain `dyn Shape` is wrapped by where the value is built. `TypeKind::Dyn` and `SemaType::Dyn` are
new. `dyn` is a contextual word (`parse_type.rs`, with a guard in `try_eat_lifetime_label` so that
`&dyn Shape` is not read as a lifetime label). The work is in the new
`sema/type_infer/dyn_trait.rs`: the object-safety check (`TYPE-138`, Rust's rule, run once the
methods of the trait are collected), `unify_coerce` (implicit coercion at typed sites, which never
changes a wrapper) and the bound, method, operator, index and `for` handling for a `dyn` receiver
(`bound_status`, `type_implements`, `call_through_bounds`, `operator_site`, `index_site` and the
`for` check each gained a `dyn` arm). The collection methods that take an element
(`List.push` and `set`, `Queue.enqueue`, `Stack.push`, `InlineList.push`, `Dictionary.set`) check
a `dyn` element against the trait, which they did for no element type before. `type_infer.rs`,
`type_table.rs`, `impl_patterns.rs`, `lifetime_check.rs`, `ast/types.rs`, `parse_type.rs` and
`errors/types/mod.rs` were touched; the interpreter was not. `crates/rd_parser/tests/dyn_trait.rs`
has 73 tests and ten fixtures were added (`ok_dyn_isolated`, `ok_dyn_combined`,
`ok_dyn_tiers_isolated` and seven `err_dyn_*`). Verification: the workspace has 1259
tests in 35 suites and none fails; all 402 `.ubl` files that existed give the same stage,
diagnostics, exit code and output as a binary built from live before the change; the last mutation pass over the new rules caught 63 of 64 mutants (one `count_ref_lifetime` arm stays unpinned), and every survivor of the earlier passes was given a test or deleted as redundant, equivalent or dead.
The docs `TRAITS_DESIGN.md` ("What S6 settled"), `TRAITS_TIERS_SPEC.md`, `DIAGNOSTICS_RULES.md`
(`TYPE-138` and the codes `dyn` reaches), `PARSER_RULES.md` (section 5.12), `PARKED_IDEAS.md` and
`ubel_stratum_rd.md` were updated with it. The added lines were checked for em dashes and first or second person.

A thirtieth delivery is a round of fixes found while testing, not a traits slice. Parser: `parse_call`
no longer consumes a `(` of its own (both callers consume it), so `f((a + b))`, `f((1, 2))` and
`list.push((x))` parse; `Parser::can_start_expr` lists every token `parse_prefix` accepts, so
`return 3.0 * r`, `return 5u32` and `return List.new()` read their value instead of returning
`void`; `|>` is lowered by `lower_pipe` to the call it stands for (`x |> f` is `f(x)`, `x |> f(a)`
is `f(x, a)`, `x |> f?` is `(f(x))?`), the head of a stage is read as a callee so `x |> a.plus` is
exactly `a.plus(x)` (the tier rule, trait dispatch and `TYPE-104` apply; a `LOW` caller of a `HIGH`
method through a pipe was accepted before), and `ExprKind::Pipe` is no longer produced. Stack: a
chain of about 68 operators on a 1 MB stack and about 526 on 8 MB overflowed the stack (type
inference needs about 15 KB per level in a debug build, about 1 KB in a release build), so
`MAX_NESTING` (1000) bounds the nesting in the parser and reports `PARSE-006` once, the new
`ubel_stratum::stack::with_big_stack` runs the CLI and `check_source` on a 256 MB stack, and
`crates/wasm_playground/build.rs` sets a 16 MiB stack at link time (a wasm build could not be run
here, so that last part is untested). Sema: an array literal of different `dyn` shapes is coerced as
an argument of a plain function, a `return`, a struct field, a field of an enum struct variant and an
element of an outer literal (`hint_array_for` in `sema/type_infer/dyn_trait.rs`). Interpreter:
`InlineList` read, assign and compound assign by index, with a negative index from the end
(`eval_index`, the assignment arm and `native_index_set` in `interpreter/eval/expr.rs`, sharing
`slot_of`). Five test files were added (`call_and_return_parsing`, `pipe`, `array_literal_hints`,
`inline_list_index`, `nesting_limit`, 91 tests) and `stack.rs` has 4 unit tests; 13 fixtures were
added (`ok_pipe_isolated`, `ok_pipe_combined`, `err_pipe_arity_isolated`, `err_pipe_type_isolated`,
`err_pipe_value_type_isolated`, `ok_call_parens_isolated`, `ok_return_literals_isolated`,
`ok_array_hint_isolated`, `ok_array_hint_combined`, `err_array_hint_not_implemented_isolated`,
`ok_inline_list_index_isolated`, `ok_nesting_long_chain_isolated`, `err_nesting_too_deep_isolated`).
Verification: the workspace has 1354 tests in 40 suites and none fails; all 414 `.ubl` files that
existed give the same stage, diagnostics, exit code and output as a binary built from live before the
change, and the 13 new ones behave as their headers say (before, the two nesting fixtures abort with a
stack overflow, `err_pipe_arity_isolated` passes sema and panics at run time, and
`ok_inline_list_index_isolated` panics at run time). The final tree has 246 files that are clean and
run, 170 that stop at sema, 9 at parse and 2 at lexing. A mutation pass over the changed rules (42
mutants) is described under the five test files in `docs/ubel_stratum_rd.md`: 37 are caught and 5
survive, all with a stated reason (two span choices and two parser shapes that no program that
exists today can tell apart, and a placeholder guard that only changes which error an already
unsupported call reports). The docs `PARSER_RULES.md` (sections 5.13 to 5.15), `DIAGNOSTICS_RULES.md`
(`PARSE-006`), `TRAITS_DESIGN.md`, `PARKED_IDEAS.md`, `ubel_stratum_cli.md`, `ubel_stratum_rd.md`,
`web/site/src/language-tour.md` and `web/site/src/project-status.md` were updated with it. Open: an
array literal as a method argument, a tail expression, a tuple variant payload and a generic callee;
a pipe stage that returns a function to apply. The added lines were checked for em dashes and first
or second person.

A thirty-first delivery is the second small-bug round: programs that type-checked and then stopped when they
ran. `sema/type_infer/builtin_ops.rs` (new) holds a table of what each operator accepts on a built-in type,
used by the binary arm (`binop_result`), the compound assignment arm and the unary arm: `+` takes every number
and a string with a string, `-` `*` `/` `%` every number, `&` `|` `^` `<<` `>>` and `~` every integer type,
unary `-` every signed integer and float, and `!` needs a `bool` (a unify, so a mismatch is `TYPE-101`);
anything else is `TYPE-139` `OperatorNotSupported`, including `-5u8`, which the old comment on the unary arm
described as accepted. The same file reports a literal tuple index past the end (`TYPE-141`), a struct literal
through an alias whose target is not a struct or an enum (`TYPE-142`), and the call of an unsuffixed integer
literal. `call_return_type` now reports every other settled callee that is not a function as `TYPE-140`
`NotCallable`, replacing `TYPE-104` for a method named `<call>` (two fixtures, `err_call_non_function` and
`err_struct_function_field_call_combined`, changed their expected code). `TypeTable::get` reads `TypeId::ERROR`
as an unknown type, which closes the compiler panics listed in `PARKED_IDEAS.md` for an expression that
already failed to type (a method receiver, the callee, the scrutinee of a `match`, an assigned value; `*5`
and `await 5` were the triggers). The lexer reads `.` after an integer as part of the number only when a
digit follows, so `7.double()` is a method call and `0..3` a range (no existing program used `3.` or an
unspaced range). Three test files were added (`sema_runtime_panics`, `number_dot_lexing`,
`already_reported_types`, 68 tests) and 12 fixtures (`ok_operators_isolated`, `ok_operators_combined`,
`err_operator_list_add_isolated`, `err_operator_bool_bitand_isolated`, `err_operator_unary_unsigned_isolated`,
`err_operator_float_bitwise_isolated`, `err_not_callable_isolated`, `err_tuple_index_isolated`,
`err_alias_struct_literal_isolated`, `err_already_reported_isolated`, `ok_number_dot_isolated`,
`ok_alias_tuple_call_isolated`). Verification: the workspace has 1422 tests in 43 suites and none
fails; the `check` result of every one of the 451 `.ubl` files in the tree was compared with a binary built
from live before the change, and only the 12 expected files differ (9 of the new fixtures, the two fixtures above, and the
LLVM example `crates/ubel_llvm/examples/u_neg_unsigned.ubl`, whose premise that sema accepts a negated unsigned
integer is now a compile error); the 370 files of `tests/fixtures` were also run and differ only in
those, and no program in the tree used a trailing-dot float or an unspaced range. A mutation pass over the
changed rules (52 mutants) catches 47; the 5 survivors, all equivalent, are named in the `sema_runtime_panics` entry
in `docs/ubel_stratum_rd.md`. `tests/fixtures/random.ubl` (one newline, no `fn main`) is deleted by
`.mdix/patches/patch.mdix`. Parked, with their evidence, in the new "small-bug round after S6" section of
`PARKED_IDEAS.md`: reserved words as names, range slicing, a fixed-size array from a literal, `int.zero()`,
`Dictionary.get`/`unwrap`, collection method arguments, `@derive(Clone)` fields. The docs
`DIAGNOSTICS_RULES.md` (`TYPE-139` to `TYPE-142`), `PARKED_IDEAS.md`, `TRAITS_DESIGN.md`, `ubel_stratum_rd.md`,
`web/site/src/language-tour.md` and `web/site/src/project-status.md` were updated with it. The added lines were
checked for em dashes and first or second person.
