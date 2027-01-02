# Project Status

Ubel Stratum is early and under active development. This page tracks
what exists today at a language level; the [CI Results](/results/) page
tracks the fixture suite and benchmark history behind these claims. These
are the development docs; see [Versions and releases](./versions.md).

## Phases

| Phase | Status | Covers |
|-------|--------|--------|
| 1 | Done | Core design, memory model, lexer, arena AST, the recursive-descent/Pratt parser |
| 2 | Done | Semantic analysis: name resolution, type inference, tier enforcement, generics, the three-tier escape-boundary checker |
| 3 | Done | Tree-walking interpreter, the current execution model |
| 4 | Started | LLVM backend, native binaries. Hand-written IR measured the three tiers, and an emitter turns a growing subset of Ubel into LLVM IR that is checked against the interpreter at every step: int, bool and string values, structs, enums and `match`, closures, arenas and the garbage-collected heap, Unicode string methods. The target program `examples/arena_demo/ast_builder.ubl` compiles. Collections, floats and sized integers, generics, traits and a `ubel build` command are not there yet (`docs/LLVM_BACKEND_STATUS.md`) |
| 5 | Not started | Standard library, package manager. (The `ubel` command and `ubel-lsp` exist as stubs; see Recently landed.) |

Phase 2 being marked done covers full generics for structs and enums,
enum discriminants and payloads, arena and pool escape checking, and
generational handles through `Pool<T>`/`Handle<T>`. It does not mean
every corner of semantic analysis is finished: LOW-tier borrow checking
has real, CFG-based loan and liveness enforcement in place (genuinely
non-lexical — a borrow's last actual use determines when it stops
conflicting, not the enclosing block) and move checking alongside it,
but the loan and move checking itself is intra-function. Declared
lifetime parameters (`[lifetime L]`) are checked for well-formedness,
and outlives enforcement verifies that a reference crossing a function
call or an `edge struct` field actually respects the declared
relationship, with a few documented scope limits (methods, references
nested inside generics, closures capturing references) — see
[The Tier Model](./tier-model.md#what-is-enforced-today) for the exact
line between what parses and type-checks versus what is actually
verified safe.

## Recently landed

- `_` as both a match wildcard and a parameter placeholder
- `@derive` for `PartialEq`, with `Eq`, `Hash`, `Ord`/`PartialOrd`, and
  `Clone` following
- Outlives/subset enforcement: lifetime well-formedness (declared names
  must exist, `where` bounds reference declared names, no outlives
  cycles), plus boundary checks at a function call and at `edge struct`
  construction, with multi-lifetime constraint propagation
- `edge struct` now participates in arena-escape checking: a named
  reference field on an `edge struct` is checked against its declared
  lifetime rather than the general arena boundary rule
- Method dispatch on user-defined structs through `extend` and inherent
  `impl` blocks, both instance methods and `Type.method()` static calls,
  with `self` now type-checked inside those bodies
- Method dispatch through `Unique<T>`/`Shared<T>`/`SyncShared<T>`
  ownership wrappers, for builtin collections and for user-defined
  struct methods, and calling a user-declared method on a `Unique<T>`
  local no longer counts as moving it, so several calls in a row are
  accepted while a genuine second move is still rejected
- Global `const` items are evaluated before `main` runs, in any
  declaration order, and assigning to one is a compile error
- `type` aliases are transparent: with `type Score = int`, a `Score` and
  an `int` are the same type, with no cast. That holds for aliases to
  primitives, collections, generic struct instances and function types,
  for generic aliases (`type Wrapped<T> = Box<T>`), for an alias of an
  alias, and for an alias declared after its use. An alias to a struct or
  enum also works where the name is built or matched (`P { x = 1 }`,
  `P.origin()`, `C.Red`, patterns), and an alias cycle is an error
- Methods on enums: an `extend` block on an enum adds instance methods and
  associated functions (`Color.make()`), an unknown method on an enum value
  is a compile error, and a struct field of function type can be called
  directly (`config.callback(4)`)
- A type mismatch inside a generic type (`List<int>` against
  `List<string>`) now points at the offending expression instead of the
  top of the file
- Mutable globals: `static NAME: Type = expr` (the type is required, and
  `pub static` exports once modules exist). A static is one value shared
  by every function: assign to it in one function and read it in another.
  It lives in the HIGH tier, so only `@tier(high)` code can read or write
  it, a `const` cannot read it, and a local or parameter of the same name
  shadows it. Pass the value into a MID or LOW function as a parameter
  instead. Initializers run once before `main`, in any declaration order,
  and the declared type types a bare literal (`static HP: u8 = 250`). A
  `@tier(...)` written on a `const` is now an error rather than ignored
- Imports are checked: `summon std.collections.List` and `from std.io summon [println as say]`
  name something the compiler provides or are `NAME-003`, and `as` renames a builtin (`L.new()`,
  `L<int>`, `say(...)`). `pub const` and `pub type` are accepted and recorded
- A `const` or `static` that depends on itself, directly or through the functions its initializer
  calls, is `NAME-009` instead of a failure at startup
- Nested generic arguments (`List<List<int>>`,
  `Dictionary<string, List<int>>`) parse, and annotated dictionaries
  type-check
- A return type annotation on a lambda is one clear parse error instead
  of two unrelated name errors, and an unknown method on a struct is
  reported once instead of twice
- Tooling stubs: a `ubel` command line (`check`, `run`, `debug-tokens`,
  with `--json` output and stable exit codes) and an `ubel-lsp` language
  server that publishes the compiler's diagnostics as you type. Both call
  the same one-function check, so an editor and the command line agree
- Fixed-width integers with real wrapping arithmetic and the full `u64`
  range (`u8`, `i8`, `u16`, `i16`, `u32`, `u64`, and the rest), numeric
  literal suffixes (`255u8`), and a literal-out-of-range diagnostic
- Unsuffixed integer literals take their type from context, the way Rust
  does: `let x: u8 = 250`, a struct field, a call argument, a return
  value, an assignment, the other operand of `+` or `<`, and a `match`
  pattern all give the literal the type the position expects, with the
  same out-of-range check (`let x: u8 = 300` is an error, not a silent
  wrap). A literal with nothing to constrain it stays a plain `int`. An
  integer literal never becomes a float on its own (`let f: float = 5`
  needs `5.0`). Ordering comparisons now work on the fixed-width integers
- A parser ambiguity fix: a bare identifier condition immediately
  followed by a block whose first statement was a plain assignment
  (`if x == y { hit_count = hit_count + 1 }`) could misparse as a
  struct literal; `if`/`while`/`for`/`match` heads no longer read a
  struct literal unless it is parenthesized
- A round of parser and run-time fixes found while testing:
  - A call whose first argument starts with a parenthesis (`f((a + b))`,
    `f((1, 2))`, `list.push((x))`) no longer fails to parse
  - `return` after a double literal, a typed integer literal or a collection
    name (`return 3.0 * r`, `return 5u32`, `return List.new()`) used to read
    as a bare `return`, so the function returned nothing; the value is read
    now
  - The pipe operator `|>` calls the stage with the piped value as its first
    argument: `x |> f` is `f(x)`, `x |> f(a)` is `f(x, a)`, `x |> f?` unwraps
    a fallible result, and a method (`x |> obj.method`) or a lambda can be a
    stage. The result has the stage's return type; before, it was typed as
    the stage itself and a stage with arguments was rejected
  - A very long expression, such as a string built from hundreds of pieces
    in one statement, overflowed the stack and aborted the compiler (in the
    browser playground it showed as "index out of bounds"). Nesting deeper
    than 1000 levels is now one clear error (`PARSE-006`), and everything
    below that runs on a large stack
  - `InlineList` indexing (`l[i]`, `l[i] = v`, a negative index counting
    from the end) type-checked but stopped at run time; it works
  - An array literal of different `dyn` shapes works as an argument of a
    function, a returned value, a struct field, an enum variant field and
    inside another literal, not only on the right of a `let` with a written
    type
- A second round of fixes, for programs that passed the type checker and then
  stopped when they ran:
  - Operators on built-in types are checked when the program is checked:
    `[1] + [2]`, `true & false`, `1.5 & 2.5`, `-x` for an unsigned `x` and
    `~true` are an error (`TYPE-139`) instead of a run-time panic, and `!5`
    needs a `bool`
  - Calling something that is not a function (`let n = 5` then `n()`) is
    `TYPE-140`, a literal tuple index past the end (`t[5]` for a pair) is
    `TYPE-141`, and a struct literal through an alias of `int` is `TYPE-142`
  - An expression that already reported an error (`*5`, `await 5`) no longer
    crashes the type checker when it is called, indexed, matched on or
    assigned
  - A `.` after an integer belongs to the number only when a digit follows
    it, so `7.double()` is a method call and `0..3` is a range without
    spaces; `3.` is no longer a float, write `3.0`

## Active work

- The trait system is being built in slices (design in `docs/TRAITS_DESIGN.md`).
  Built: `impl Trait for Type` works and is checked (missing and extra methods,
  signature mismatches, overlap), default methods are inherited or overridden,
  `Self` resolves, an inherent method beats a trait method, two traits
  supplying one name are told apart with `Trait.method(value)`, and a call
  made through a trait runs the trait's method. Trait bounds on generic
  functions, structs and enums are enforced: a call or construction with a
  type that lacks the impl is an error, and a method call on a type parameter
  with no bound is an error. `PartialEq`, `Eq`, `PartialOrd`, `Ord` and
  `Clone` exist without being declared, with an `Ordering` enum, and work as
  bounds and as methods on built-in and derived types. `Hash` and a `Hasher`
  struct exist too, and a `Dictionary` key must be `Hash`. Hand-written impls of
  those traits are accepted and called by `==`, the ordering operators,
  `contains`, dictionary lookups, sorting and grouping, and by derived
  comparison, hashing and cloning inside other values. A trait can build on
  others (`trait B: A + C`): an impl needs the impls beneath it, a bound on `B`
  also gives what `A` and `C` provide, and a trait that builds on itself is an
  error. A trait can take type parameters (`trait Convert<T>`), a bound can
  name them (`T: Convert<int>`), and a trait can build on a generic one. A
  method can declare generic parameters of its own, with bounds, and a trait
  can declare generic methods that an impl repeats; a bound on a type alias's
  parameter holds at every use of the alias. A primitive, a tuple or an array
  can implement a trait and take `extend` methods, and a prelude trait can be
  written by hand where the type lacks it (`Hash` for `double`). Impls and `extend`
  blocks also work for generic types (`impl<T: Show> Show for Box<T>`, `impl Show
  for Box<int>`, `extend<T> List<T>`), for `List`, `Dictionary`, `Queue`, `Stack`
  and `InlineList`, and an impl can be conditional on a bound of its parameter. A call on a value
  (`value.method()`), on a type (`Type.make()`) or through a trait obeys the tier
  rule: a `LOW` or `MID` function cannot call a method that is `HIGH`. A method has
  the tier written on it, on its `impl`, `extend`, struct or trait, or on a
  `@tier(...) { }` block around them. A trait method has a tier too, and an impl
  method has to equal it (a method that writes none takes the trait's). The prelude
  traits are `@tier(low)`, so a hand-written `eq`, `hash` or `clone` is `LOW`. A struct
  or enum can implement `Display` (`fn to_string(self) string`) to decide how
  `println`, `{x}` and `to_string` show it, at any depth; a struct prints its fields in
  declaration order. A struct or enum can implement `Iterator<T>` (`fn next(self) T?`)
  so that `for x in value` calls `next` until it returns `null`; `Queue`, `Stack` and
  `Dictionary` can be looped over too, and a `for` over anything that cannot be walked is
  a compile error instead of a run-time panic. A struct or enum can implement the operator
  traits (`Add`, `Sub`, `Mul`, `Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr`, `Neg`
  and `BitNot`), so `a + b`, `a *= b`, `-a` and `~a` call it; a type can have one impl per
  kind of right operand (`Vec2 * double` and `Vec2 * Vec2`), a number can take a struct on
  its right (`2.0 * v`), and an operator with no impl, or on an unbounded type parameter, is a
  compile error instead of a run-time panic. A struct or enum can also implement `Index` and
  `IndexSet`, so `a[i]`, `a[i] = v` and `a[i] += v` call it (one impl per kind of index, and a
  `List` or a `Dictionary` satisfies the same bounds); `List`, `Dictionary`, string and tuple
  indexing is typed, and indexing what the run time cannot index is a compile error. A `dyn Trait`
  type (`dyn Shape`, `&dyn Shape`, `Unique<dyn Shape>`) holds a value of any type that implements
  the trait, in every tier: a list can hold a circle and a square, a call on an element runs its own
  impl, a trait that cannot work that way (a method with no `self`, a generic method, or `Self` in a
  signature) is a compile error, and a value whose type does not implement the trait is a compile
  error instead of a run-time panic. Next: associated types
- Async and synchronization are designed (`docs/ASYNC_SYNC_DESIGN.md`, decided 2026-11-14): tasks
  run in parallel on a thread pool in every tier, `async` and `await` become compiler-generated
  state machines, a compile-time rule decides what may be shared between tasks, and the usual
  locks, atomics and channels ship. The async core has landed (2026-11-17): `async fn` with a
  `Task<T>` result, cold tasks, `await`, async blocks and every tier, all without threads. The `using` cleanup has landed too (2026-11-18): a `using` block calls the
  `dispose` of each bound value whose type implements `Dispose`. Tasks run on real threads too
  (2026-11-19): `Task.spawn` hands a task to a pool of workers, values are copied at the boundary, and
  `join()` waits. The pool runs on an executor interface (2026-11-21): a host can lend its own
  threads or fibers, and `ubel run --workers N` or `UBEL_WORKERS` sets the worker count. `Send` and `Sync` exist
  as marker traits with checked impls and `unsafe impl` (2026-11-24), and `Task.spawn` takes only a
  task that is `Send` (2026-11-27). `SyncShared<T>` has a lock of its own and can be made in every tier
  (2026-11-29), and `Atomic<T>` with the `MemoryOrder` orderings exists, with every wait going through the
  executor (2026-11-30), and `Mutex<T>` and `RwLock<T>` exist, with guards that `using` binds (2026-12-03), and `Channel<T>` exists, bounded or not, ended by `close()`
  (2026-12-08), and `Condvar`, `Semaphore` and `Barrier` exist (2026-12-09), and so do `Duration`, `Instant` and the timed waits (2026-12-10), and so do the try and timed forms of the locks and `AsyncMutex<T>` (2026-12-14), and a task that waits no longer holds the program back, because the pool starts an extra worker (2026-12-15), and a `Task.scope()` block waits for its tasks, which may borrow shared data, a task can be cancelled and
  stops in every wait, a panic can be captured as a failure, and a task that nobody awaited reports its failure
  (2026-12-18), and a method of a trait may be `async`, called on a type, through a bound or through a `dyn` (2026-12-22). Next: the native backend for async code
- Modules (`summon`) load from several files under `ubel check` and `ubel run` (2026-12-25): a
  module is a file named by its path, everything is private unless marked `pub`, modules may summon
  each other in a cycle, and `@tier` on the `package` line sets a file's default tier. The
  language server checks programs of several files too (2026-12-30). Not built: native builds
  of several files, the playground over several files, and packages. See
  [Modules and imports](./guide/modules.md)
- Still to decide: whether struct fields get default values. The literal
  typing it depended on has landed, so it can be taken up next
- The language server publishes diagnostics only; hover, go to
  definition and completion are not built

## Known gaps, tracked rather than hidden

- The variable of a range loop (`for i in 0 .. n`) has no type yet, so a wrong use of it, such as
  `let s: string = i`, passes `ubel check` and fails when the program runs
- Arguments to built-in collection methods are not type-checked, so
  `list.push(200)` on a `List<u8>` stores a plain `int` and a later
  `list[0] + 100` fails when the program runs
- Format specs for sign, zero padding and numeric base (`{x:+}`,
  `{x:05}`, `{x:x}`) work on plain `int` only, not on the fixed-width
  integers
- An array literal of different `dyn` shapes is still typed by its first
  element as the argument of a method call, the tail expression of a
  function, a tuple variant payload and an argument of a generic function
- A task is awaited at most once, and a second `await` of the same task stops the program when it
  runs; there is no compile-time check for it yet. The native backend does not build async code
- `using` runs the `dispose` of a bound value only when its type implements `Dispose`. A binding of any
  other type is accepted and has no cleanup, and a binding moved out inside the block is still
  cleaned up at the end
- `fail` is accepted in a function whose result is not fallible, and the failure propagates when
  the program runs (`fn f() void { fail "x" }` checks clean)
- A lock has no `try_lock` and no timeout yet. A
  task that waits for a lock waits through the executor, and two locks taken in opposite order by two
  tasks can still wait for each other. A statement that starts with `*g` continues the line before it,
  so that line ends with `;`
- A `const` initializer that calls a function which reads another `const` stops with
  `undefined name` when the program runs, with no cycle involved. Pass the constant to the
  function as an argument. A cycle through a method, a function value or a trait object passes
  the check and stops the program at startup
- `low`, `mid`, `high`, `with`, `using` and `Task` are reserved, so they
  cannot be used as a function, field, method or struct name
- A range used as an index (`a[1 .. 3]`) is not a slice, and a fixed-size
  array type (`[3]int`) cannot be built from a literal
- `Dictionary.get` is typed as the value and is `null` at run time for a
  missing key, so a chained `.unwrap()` on it passes the type checker and
  stops when the program runs
- `pub` written on a `const` or `type` item, and `@tier(...)` written on
  a `type` item, are parsed and then ignored; constants are global to
  the file and readable from every tier
- The interpreter runs every tier on the same reference-counted values;
  `with arena` blocks are validated by the tier checker but do not yet
  allocate or free real memory, that lands with the LLVM backend
- No package manager, no installable compiler, no standard library
  beyond the built-in collection and instance methods documented in the
  [Language Tour](./language-tour.md)

## Source and deeper documentation

The [GitHub repository](https://github.com/MidManStudio/ubel_stratum)
carries the full engineering documentation this site draws from:
`MEMORY_MODEL.md`, `PARSER_RULES.md`, `DIAGNOSTICS_RULES.md`,
`ENUM_RULES.md`, `GENERICS_RULES.md`, `DATASTRUCTURES.md`, and
`PARKED_IDEAS.md` among others, each maintained alongside the code it
describes rather than as a separate, drifting reference.
