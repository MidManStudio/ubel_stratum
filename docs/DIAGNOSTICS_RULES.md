# Ubel Stratum — Diagnostics Rules

> **Canonical reference for every error, warning, and suggestion the
> compiler ever prints.
> Every contributor reads this before touching `error_management/`.**

---

## 0. Why this document exists

A language lives or dies by how well it tells you what you did wrong.
Rust's error messages are good not by accident — they name the exact
problem, point at the exact span, and usually tell you the exact fix.
That's the bar for Ubel Stratum's diagnostics, and until this document
existed, the compiler wasn't close to it: three separate, drifting
renderers existed (`diagnostics.rs::DiagnosticFormatter`,
`logger.rs::Logger::formatted_error`, and an inline copy in
`error_manager.rs`), only one was ever actually wired up, none of them
drew more than a single `^` regardless of span length, and the one tool
a person actually runs (`diagnose.rs`, and by extension the CI pipeline
dashboard) printed raw Rust `{:?}` Debug dumps instead of any of them.

All of that is fixed as of this document. There is now exactly one
renderer (`error_management/render.rs`), every error type implements
one trait (`Diagnosable`) to feed it, and `diagnose.rs` calls it. This
document is the spec for that renderer and the house style for every
message that flows through it — read it before adding a new error
variant, not after.

---

## 1. The format, worked example

Every diagnostic renders as this shape. This is real, current output —
not a mockup — captured from `err_duplicate_def.ubl`:

```
>>> error[NAME-002]: `x` is already defined in this scope
  --> 7:5
    |
  7 |     let x = 2    // ERROR: `x` is already defined in this scope
    |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
  ~> note: first defined here
    --> 6:5
      |
    6 |     let x = 1
      |     ^^^^^^^^^
  <~
<<<
```

Line by line:

| Line | What it is |
|---|---|
| `>>> error[CODE]: message` | Always the first line. `CODE` is a stable, greppable identifier (§4). `message` is one sentence, lowercase after the colon, no trailing period (§2). `>>>` opens the whole-diagnostic fold region — see §5. |
| `  --> line:col` | The primary location. Two-space indent, always. |
| `    \| ` / `  N \| <source>` | The gutter and the exact source line the span is on. Gutter width tracks the line number's own digit count (`104 \|` is wider than `7 \|`) — this is the one place a hand-rolled fixed-width gutter breaks, so don't reintroduce one. |
| `    \| ^^^^^^^^` | The underline. **Full width of the span, not one character** — this is the whole reason `render.rs` exists instead of the three things it replaced. |
| `  ~> note: ...` | Opens a secondary-span block with its own nested `-->`/gutter/underline, indented one level deeper. Optional — only errors that reference another location use it (right now: `NameError::DuplicateDefinition`, `TypeError::TypeMismatch` when `because_of` is set). |
| `  <~` | Closes the `~>` block directly above it. Every `~>` has exactly one matching `<~`, even a one-line `help` with no nested span. |
| `  ~> help: ...` | Opens a plain-text suggestion block, no location. Optional. Also closed by its own `  <~`. |
| `<<<` | Closes the whole diagnostic. Pairs with the opening `>>>`. Always the last line. See §5. |

---

## 2. Message-writing rules

These apply to every `message()` and `suggestion()`/`~> help:` body in
`errors/`.

1. **Lowercase after the colon**, matching rustc: `error: unexpected
   token`, not `error: Unexpected token`. Three of the four error type
   files were inconsistent about this before this document — check
   your new message against a sibling in the *same* file, not just
   against memory, since the inconsistency was file-by-file, not
   scattered.
   - Exception: a token, type name, or identifier in backticks keeps
     its own casing (`` `List<int>` ``), and so does an acronym used as
     a proper noun (`LINQ query expressions...` is correct as-is —
     the L isn't an artificially-capitalized sentence-starter, it's an
     acronym that's always uppercase).
   - Exception: tier names (`HIGH`, `MID`, `LOW`) stay uppercase
     wherever they appear, matching how `docs/MEMORY_MODEL.md` refers
     to them everywhere else. Treat them as proper nouns for this
     language, not as English words that happen to need emphasis.
2. **No trailing period** on the `message()` line. `~> help:` and
   `~> note:` text also skip the trailing period — matches the rest of
   the format's terse, label-like tone.
3. **State the fix, not just the problem**, whenever there IS a fix
   that isn't obvious from the message alone. `TypeMismatch` doesn't
   need a `suggestion()` — "expected `int`, found `string`" already
   tells you everything. `ArenaRefEscapesBoundary` does — "you can't do
   that" is true but useless without "restructure with the callback
   pattern instead." If you can't write a suggestion that adds real
   information beyond the message, leave `suggestion()` returning
   `None` for that variant rather than padding with something generic
   like "fix this error."
4. **Use backticks around anything the person would type or see in
   their own source**: types, identifiers, keywords, operators. Never
   backtick a category name (`type mismatch`, not `` `type mismatch` ``).
5. **Never use `{:?}` (Debug) to format a user-facing value that has a
   real `Display` impl.** `TokenType` has one — `parse_error.rs` used
   to print `` unexpected `Ident("foo")` `` via `{:?}` instead of the
   readable `` unexpected `foo` `` via `{}`. This was a real bug, now
   fixed, and the kind of thing to check for in any new message that
   embeds a token or type.
6. **Never use emoji.** Not in a message, not in a suggestion, not in
   a caller's `println!`/`eprintln!` around a diagnostic. This isn't
   stylistic pickiness: `diagnose.rs`'s output is captured to a file
   and re-displayed inside an HTML `<pre>` block by the pipeline
   dashboard, and an emoji is exactly as disruptive there as an ANSI
   escape code is (see §6) — it's noise a machine has to work around,
   not information. `crates/parser/src/main.rs` had `❌`/`✅` in its
   log lines before this document; they're gone now. If you're
   tempted to reach for one to mark pass/fail, `status: OK` /
   `status: FAIL` (already the house convention in `diagnose.rs`) says
   the same thing and greps cleanly.

---

## 3. Secondary spans

Use `secondary_spans()` (default: empty) whenever an error is fully
explained only by pointing at TWO places, not one — "you did X here,
but Y already happened there." The pattern, from `NameError`:

```rust
fn secondary_spans(&self) -> Vec<(Span, String)> {
    match self {
        NameError::DuplicateDefinition { first_defined, .. } =>
            vec![(*first_defined, "first defined here".to_string())],
        _ => Vec::new(),
    }
}
```

Don't reach for this to explain *why* a rule exists (that's what
`suggestion()`/`~> help:` is for) — only for a genuine second location.
`TypeError::TypeMismatch`'s `because_of` field is the other real user
of this today: when a type was established somewhere other than the
mismatch site, `~> note: expected type was established here` points at
it instead of the old text-only `"Type was established at line N"` —
show the actual line, don't just cite a line number.

---

## 4. Error Code Registry

Format: `<PHASE>-<NNN>`. Stable once assigned — never renumber an
existing code, even if the variant's wording changes. If a variant is
removed, retire its code; don't reassign the number to something else.

`TypeError` used to carry two number ranges in one enum (`TYPE-1xx`
ordinary type checking, `TYPE-2xx` tier & arena enforcement) as
groundwork for a later physical split — see §9. That split is done:
`TYPE-2xx` moved out entirely and now lives as its own `TIER-0xx`
family in `TierError`.

### LEX-0xx — `errors/lexical/mod.rs`

| Code | Variant |
|---|---|
| LEX-001 | UnexpectedChar |
| LEX-002 | UnterminatedString |
| LEX-003 | UnterminatedBlockComment |
| LEX-004 | InvalidNumber |
| LEX-005 | InvalidEscape |
| LEX-006 | InvalidInterpolation |
| LEX-007 | InvalidCharLiteral |

### PARSE-0xx — `errors/parse/mod.rs`

| Code | Variant |
|---|---|
| PARSE-001 | UnexpectedToken |
| PARSE-002 | UnexpectedEof |
| PARSE-003 | UnclosedDelimiter |
| PARSE-004 | IllegalInContext |
| PARSE-005 | Raw |
| PARSE-006 | NestingTooDeep |

### NAME-0xx — `errors/naming/mod.rs`

| Code | Variant |
|---|---|
| NAME-001 | UndefinedName |
| NAME-002 | DuplicateDefinition |
| NAME-003 | UnresolvedImport |
| NAME-004 | UnresolvedPathSegment |
| NAME-005 | SelfOutsideMethod |
| NAME-006 | UnresolvedTypeParam |
| NAME-007 | AssignToConst |
| NAME-008 | StaticInConst |
| NAME-009 | InitializationCycle |
| NAME-010 | PrivateItem |
| NAME-011 | PackageMismatch |
| NAME-012 | AmbiguousImport |
| NAME-013 | ModuleNotAnItem |
| NAME-014 | TraitNotInScope |

### TYPE-1xx — ordinary type checking, `errors/types/mod.rs`

| Code | Variant |
|---|---|
| TYPE-101 | TypeMismatch |
| TYPE-102 | ArgumentCountMismatch |
| TYPE-103 | NoSuchField |
| TYPE-104 | NoSuchMethod |
| TYPE-105 | TryOnNonFallible |
| TYPE-106 | AwaitOnNonTask |
| TYPE-107 | CannotInferType |
| TYPE-108 | GenericArgCountMismatch |
| TYPE-109 | UnknownVariant |
| TYPE-110 | VariantArityMismatch |
| TYPE-111 | NonExhaustiveMatch |
| TYPE-112 | MixedDiscriminantAndPayload |
| TYPE-113 | InlineListCapacityNotLiteral |
| TYPE-114 | DerefOnNonReference |
| TYPE-115 | InvalidFormatSpec |
| TYPE-116 | UnknownDeriveTrait |
| TYPE-117 | DeriveRequiresOther |
| TYPE-118 | TypeNotOrderable |
| TYPE-119 | AlternateFormatWithoutBase |
| TYPE-120 | IntLiteralOutOfRange |
| TYPE-121 | TypeAliasCycle |
| TYPE-122 | NotATrait |
| TYPE-123 | TraitMethodMissing |
| TYPE-124 | UnknownTraitMethod |
| TYPE-125 | TraitMethodSignatureMismatch |
| TYPE-126 | UnsatisfiedBound |
| TYPE-127 | AmbiguousTraitMethod |
| TYPE-128 | OverlappingImpl |
| TYPE-129 | UnsupportedTraitFeature |
| TYPE-130 | MethodOnUnboundedParam |
| TYPE-131 | OperatorNeedsBound |
| TYPE-132 | MissingSupertraitImpl |
| TYPE-133 | SupertraitCycle |
| TYPE-134 | ConflictingBounds |
| TYPE-135 | NotIterable |
| TYPE-136 | OperatorNotImplemented |
| TYPE-137 | NotIndexable |
| TYPE-138 | NotObjectSafe |
| TYPE-139 | OperatorNotSupported |
| TYPE-140 | NotCallable |
| TYPE-141 | TupleIndexOutOfRange |
| TYPE-142 | NotAStruct |
| TYPE-143 | AwaitOutsideAsync |
| TYPE-144 | AsyncReturnNotTask |
| TYPE-145 | MarkerImplField |
| TYPE-146 | UnsafeImplNotMarker |
| TYPE-147 | TaskNotSend |
| TYPE-148 | SyncSharedNotSend |
| TYPE-149 | AtomicNotScalar |
| TYPE-150 | AtomicOrderNotAllowed |
| TYPE-151 | LockNotSend |
| TYPE-152 | GuardNotInUsing |
| TYPE-153 | WriteThroughReadGuard |
| TYPE-154 | GuardAcrossAwait |
| TYPE-155 | ChannelNotSend |
| TYPE-156 | ScopeNotInUsing |
| TYPE-157 | ScopeBorrowConflict |
| TYPE-158 | MissingField |
| TYPE-159 | InvalidCast |

### TIER-0xx — tier & arena enforcement, `errors/tier/mod.rs`

| Code | Variant |
|---|---|
| TIER-001 | ArenaInWrongTier |
| TIER-002 | *(retired; was `AwaitInWrongTier`. `await` is legal in every tier since AS2, see the detailed entry below)* |
| TIER-003 | *(retired; was `AsyncFunctionNotHigh`. `async fn` is legal in every tier since AS2, see the detailed entry below)* |
| TIER-004 | ArenaRefEscapesBoundary |
| TIER-005 | IllegalTierCall |
| TIER-006 | MidReturnContainsArenaRef |
| TIER-007 | *(retired — was `LinqInWrongTier`; LINQ query syntax was removed in favor of `Linqerizer<T>`, a value/type rather than dedicated grammar — see the detailed entry below)* |
| TIER-008 | MethodInWrongTier |
| TIER-009 | CollectionConstructionInLowTier |
| TIER-010 | PoolInWrongTier |
| TIER-011 | PoolRefEscapesBoundary |
| TIER-012 | MidReturnContainsPoolRef |
| TIER-013 | PoolConstructedOutsideBlock |
| TIER-014 | OwnershipWrapperOutsideLowTier |
| TIER-015 | StaticAccessOutsideHigh |
| TIER-016 | TraitMethodTierMismatch |
| TIER-017 | LowCallsUnknownClosure |
| TIER-018 | UnsafeFunctionOutsideUnsafe |
| TIER-019 | ExternCallOutsideLow |
| TIER-020 | PtrOutsideLow |

Physically split out of `TypeError` — see §9. Variant names and
meaning are unchanged from their `TYPE-2xx` days; only the enum and
the code prefix moved. The numeric tail was *not* kept stable across
the move (`TYPE-201` did not become `TIER-201`) — the whole range got
a fresh prefix and renumbered from 1, since these seven no longer
share a namespace with `TYPE-1xx`. See §9 for why that's still
consistent with "never renumber an existing code" above.

### BORROW-0xx — LOW-tier borrow checking, `errors/borrow/mod.rs`

| Code | Variant |
|---|---|
| BORROW-001 | ConflictingAccessWhileBorrowed |

New family, Phase D of the borrow checker (`sema/borrow_check.rs`) — not
a split-out of an existing enum the way `TIER-0xx` was. Only one variant
today; see `borrow_check.rs`'s own module doc for the checker's current
scope (mutable loans only, traceable-carrier loans only, no
intra-statement checking yet) — each of those boundaries is a real,
separate, documented follow-up, not silently dropped.

### MOVE-0xx — LOW-tier move checking, `errors/move_check/mod.rs`

| Code | Variant |
|---|---|
| MOVE-001 | UseAfterMove |
| MOVE-002 | CopyFieldNotCopy |
| MOVE-003 | NotOwned |

Since S4a `MOVE-001` and `MOVE-003` come from `sema/move_paths.rs`, by place and by inferred type, with Rust's rules
(docs/LOW_DESIGN.md). What follows about how `MOVE-001` is found describes the first version.

New family, not folded into `BORROW-0xx` even though both live under
LOW-tier's umbrella — aliasing (loans) and consuming (moves) are
genuinely different questions about a value, same call `borrow`'s own
family made rather than being a split-out of an existing enum. Fires
from `sema/move_check.rs`'s reachability fixed point, seeded by
`sema/move_facts.rs`'s move-candidate collection — see both modules'
doc comments for exactly how a `Unique<T>` local gets identified as
move-tracked (syntactic: an explicit `Unique<...>` annotation, or an
initializer that's directly a `Unique.new(...)` call — not real type
inference) and what counts as consuming it (any bare, non-`&`/`&mut`
use). May-analysis, same philosophy `BORROW-001` already uses: a value
that *might* already be moved on some incoming path is rejected
unconditionally. One design point worth naming since it isn't obvious
from the diagnostic alone: the reachability check allows a move point
to reach *itself*, which is what catches a value consumed on every loop
iteration without ever being reinitialized in between — in that case
`moved_span` and `used_span` end up pointing at the same line, which is
correct, not a rendering bug (see `err_move_in_loop_combined.ubl`).
Scope, today: only `let`-bound locals are tracked, not `Unique<T>`-typed
*parameters* — real, separate follow-up, not silently assumed safe; a
method-call receiver (`a.method()`) is conservatively treated as a move
of `a`, the safe direction while method dispatch through a `Unique`
wrapper is itself still an open question elsewhere (`MEMORY_MODEL.md`
§9).

### LIFETIME-0xx: lifetime declaration well-formedness + outlives enforcement, `errors/lifetime/mod.rs`

| Code | Variant |
|---|---|
| LIFETIME-001 | UndeclaredLifetime |
| LIFETIME-002 | DuplicateLifetimeParam |
| LIFETIME-003 | OutlivesCycle |
| LIFETIME-004 | BoundaryTooShort |
| LIFETIME-005 | OutlivesConstraintViolated |
| LIFETIME-006 | NonLocalBoundaryValue |

New family, not folded into `BORROW-0xx`/`MOVE-0xx` even though all
three eventually serve the same LOW-tier memory-safety story
(`MEMORY_MODEL.md` §9/§12): this one is a purely structural check over
declared names and constraints in `[lifetime L]`/`[lifetime L where L
outlives M]` on functions and `edge struct`s, no CFG or liveness fixed
point involved, so it doesn't share `borrow_check.rs`/`move_check.rs`'s
machinery or scope. Fires from `sema/lifetime_check.rs`, a new pass
that runs right after name resolution, before type inference, since it
needs neither. Checks a declaration's own lifetime names are declared
once each, that every name a `where` clause references is one of them,
that the declared `outlives` constraints don't form a cycle (including
the trivial `L outlives L` case), and that every `&name`/`ref name`
written directly in that same declaration's own signature or fields
(however deeply nested inside other types) names one of them. Does
*not* check that real usage in a function body actually respects a
declared bound — that's the actual outlives/subset fixed point, still
the borrow checker's job, and still unbuilt.

### CFG-0xx - `errors/cfg/mod.rs`

| Code | Variant | Severity |
|---|---|---|
| CFG-001 | InvalidPredicate | Error |
| CFG-002 | UnknownBuiltinPredicate | Error |
| CFG-003 | UndeclaredCustomCfg | Error |
| CFG-004 | InvalidCheckCfgSpec | Error |
| CFG-005 | UnsupportedTarget | Error |
| CFG-006 | EntryDisabled | Error |
| CFG-007 | CfgAttrRecursion | Error |
| CFG-008 | TargetTripleBrittle | Warning |

Fires from `ast/cfg_filter.rs` and CLI cfg flag validation. Enforces
`--check-cfg` declarations for custom keys and features, host-only target
validation until LLVM cross-compilation lands, package-line `@cfg` gating,
`@cfg_attr` recursion bounds, and the `target.triple` brittleness warning.

### TEST-0xx — `errors/test/mod.rs`

| Code | Variant |
|---|---|
| TEST-001 | InvalidTarget |
| TEST-002 | ConflictingAttributes |
| TEST-003 | DuplicateAttribute |
| TEST-004 | UnknownArg |
| TEST-005 | InvalidSignature |
| TEST-006 | DuplicateBenchAttribute |
| TEST-007 | UnknownBenchArg |
| TEST-008 | InvalidBenchSignature |

Fires from `sema/test_check.rs` (Pass 8). Validates `@test` and `@bench`
placement, mutual exclusion between `@test` and `@bench`, duplicate `@test`
and `@bench`, supported modifier arguments (`ignore`, `should_panic` for
`@test`; `ignore`, `warmup = <>=0>`, `iters = <>=1>` for `@bench`), and
signatures (`void` / `async Task<void>` for `@test`; sync `fn()` or
`fn(b: Bencher)` returning `void` for TB3 `@bench`, with `b.iter`,
`b.iter_with_setup`, and `std.bench.black_box`; `async @bench` remains
rejected with `TEST-008`).

**Adding a new variant:** append at the end of its class's range
(don't renumber to keep things "tidy" — see above), add the `code()`
match arm, add a row to the relevant table above, and add an entry to
the full reference below — all in the same change. A variant without a
code doesn't compile (`Diagnosable::code` has no default) — the
registry can't silently drift out of sync with the enum the way the
old inline suggestion text used to drift from what `report_section`
actually printed. What *can* still drift silently: a brand-new error
*class* not being drained by every place that walks `ErrorManager`'s
output — see §9's case study, this reorg found exactly that gap.

### Full reference — message, suggestion, severity

Compact stand-in for what a per-code `rustc --explain`-style page
would say. Appended here in the same change that adds the variant,
same discipline as the tables above. Severity is always *Error*
today — `Diagnosable` has no warning tier yet, so this column is a
placeholder for if/when one gets added, not a claim that warnings
currently exist. This is deliberately lighter-weight than the ~33 full
worked-example pages proposed in §9 — those are still a separate,
larger effort, not started.

**LEX-0xx**
- `LEX-001` `UnexpectedChar` — *Error*. "Unexpected character '{ch}'". Suggestion only when the lexer has a specific guess for what was meant; otherwise none.
- `LEX-002` `UnterminatedString` — *Error*. "Unterminated {kind} string literal" (Normal/Interpolated/Verbatim/InterpolatedVerbatim). Suggestion: add the missing closing quote.
- `LEX-003` `UnterminatedBlockComment` — *Error*. "Unterminated block comment (nesting level: N)". Suggestion: add closing `*/`.
- `LEX-004` `InvalidNumber` — *Error*. "Invalid number literal 'text': reason". Suggestion is heuristic: extra `..` → remove it; bare `0x`/`0b` → add digits; otherwise none.
- `LEX-005` `InvalidEscape` — *Error*. "Invalid escape sequence 'seq'". Suggestion lists the valid escape sequences.
- `LEX-006` `InvalidInterpolation` — *Error*. Message and suggestion both passed through verbatim from the interpolation parser.
- `LEX-007` `InvalidCharLiteral` — *Error*. "Invalid character literal 'content': reason". Suggestion: a char literal must contain exactly one character.

**PARSE-0xx**
- `PARSE-001` `UnexpectedToken` — *Error*. "unexpected `found` while parsing context, expected: ...". Suggestion only when exactly one token was expected ("try replacing `found` with expected").
- `PARSE-002` `UnexpectedEof` — *Error*. "unexpected end of file while parsing context, expected: ...". No suggestion.
- `PARSE-003` `UnclosedDelimiter` — *Error*. "unclosed `delim` — found `x` instead" or "...reached end of file" if nothing closed it. Suggestion: add the matching closing delimiter.
- `PARSE-004` `IllegalInContext` — *Error*. "`what` is not allowed here: reason". Suggestion passed through verbatim when the caller supplies one. Also raised for a return type annotation on a lambda, for a `@tier(...)` written on a `const` (a const is readable from every tier, so the annotation would have no effect), and for `@tier(mid)` or `@tier(low)` written on a `static` (`@tier(high)` is accepted as a redundant spelling). A tier BLOCK around a const or static is not an own annotation and is not reported. `async` on a method declared in a trait, or on a method of a trait impl, was this error too until AS7, which accepts both. `async fn` outside `@tier(high)` was reported here until AS2 and is legal now.
- `PARSE-005` `Raw` — *Error*. Message passed through verbatim, no suggestion. Escape hatch for parser errors that don't fit the other four shapes.
- `PARSE-006` `NestingTooDeep` — *Error*. "expression or block nested more than 1000 levels deep", at the token where the limit is passed. Suggestion: "split it into several statements, or join pieces with a collection method". A chain such as `a + b + c + ...` counts one level per operator, and parentheses, calls and blocks one level each. Fatal in the sense that no parse error after it is reported (errors before it are kept), because the unclosed delimiters of the over-deep construct make the rest of the file unreliable. The limit is `MAX_NESTING` in `rd_parser/src/parser.rs`; see `PARSER_RULES.md` section 5.14 for why it exists and how the stack is sized for it.

**NAME-0xx**
- `NAME-001` `UndefinedName` — *Error*. "undefined name `x`". Suggestion: "did you mean `y`?" when a close match was found, otherwise none. A written type that names nothing is this error too (`sema/type_names.rs`), in every position: inference gives an unknown name the type `Unknown`, which unifies with everything. Trait names, struct literals and `Enum.Variant` patterns are reported where they are resolved. A name in the arguments of an `impl` or `extend` target that nothing declares is an open position, not an error.
- `NAME-002` `DuplicateDefinition` — *Error*. "`x` is already defined in this scope". No suggestion. A rename (`as`) onto the name of another builtin, another import or an item in the file is this error too. A builtin has no place in the source, so that report has no "first defined here" note.
- `NAME-003` `UnresolvedImport` — *Error*. "cannot resolve import path `x`". No suggestion. Reported once per path, where the `summon` is written: a member the std module does not have (`std.collections.Frobnicate`), a name from the wrong module, a module that does not exist, a module path with no member (`summon std.collections`), and any path outside `std`, which cannot resolve before files can be loaded. A `from` whose module path is bad is one report however many names follow it. The local name is still declared, so a use of it adds no `NAME-001`. The names that exist are the table in `crates/core/src/builtins/std_modules.rs`.
- `NAME-004` `UnresolvedPathSegment` — *Error*. "no member `seg` in `resolved-so-far` (while resolving `full-path`)". No suggestion.
- `NAME-005` `SelfOutsideMethod` — *Error*. "`self` can only be used inside a method body". Suggestion: move the code into a method that takes `self`.
- `NAME-006` `UnresolvedTypeParam` — *Error*. "unknown type parameter `x`". No suggestion.
- `NAME-007` `AssignToConst` — *Error*. "cannot assign to constant `x`". Suggestion: constants are initialized once, use a `let` binding if the value needs to change. Fires for plain and compound assignment; a local `let` that shadows the constant's name stays assignable.
- `NAME-008` `StaticInConst` — *Error*. "a constant cannot read the static `x`". Suggestion: make the other item a `const` too, or initialize this value from a `static`. Fires from name resolution when an identifier inside a `const` initializer resolves to a `static`: a const is evaluated once at startup (and again if it had to wait for a later constant), so it cannot depend on a mutable global's current value. A `static` initializer reading a const or another static is fine.
- `NAME-009` `InitializationCycle` — *Error*. "`x` depends on itself while it is being initialized" for one item, "initialization cycle among `a`, `b`" for several (the constants, statics and functions on the cycle, in source order). Suggestion: break the cycle, initialize one of the items from a literal or compute it inside a function that runs after startup. A secondary span marks each other constant or static on the cycle. Fires from name resolution after every body has been walked: one node per constant, static and top-level function, an edge to every constant, static or function a body or initializer names, and a constant or static that can reach itself is on a cycle. Each separate cycle is one report. Recursion among functions alone is not a cycle. Limits: conservative, because a function that names the item on a branch that never runs during initialization is still an edge; a method called with dot syntax, a call through a function value held in a variable and a call through a trait object are not followed, and a cycle through one of those still stops the program when it starts.
- `NAME-010` `PrivateItem` — *Error*. "`x` is private to module `m`". Suggestion: mark it `pub`. A secondary span marks the declaration. An item is reported by the module linker where it is summoned or written as `module.item`; a field or method (`Type.name`) by a pass that runs after sema over a linked program, because it needs the receiver's type. A struct literal of a struct with a private field counts.
- `NAME-011` `PackageMismatch` — *Error*. A `package` line that differs from the module named by the file's path. Checked by `ubel check`, `run` and `build`; a single buffer with no path (language server, playground) is not checked.
- `NAME-012` `AmbiguousImport` — *Error*. A dotted `summon a.b.c` where `a.b.c` is a module and `a.b` declares an item `c`.
- `NAME-013` `ModuleNotAnItem` — *Error*. A summoned module used where a value or type is needed.
- `NAME-014` `TraitNotInScope` — *Error*. "`m` is a method of trait `T`, which is not summoned here". Suggestion: the `from .. summon` line to add. Reported by the pass that runs after sema over a linked program. A type's own methods, prelude traits, `dyn` receivers, bounded type parameters and calls that name the trait need no summon. Two traits supplying one name are `TYPE-127` whether or not both are summoned.

**TYPE-1xx**
- `TYPE-101` `TypeMismatch` — *Error*. "type mismatch: expected `x`, found `y`". No suggestion; carries a secondary span at where the expected type was established, when known.
- `TYPE-102` `ArgumentCountMismatch` — *Error*. "expected N argument(s), found M". No suggestion.
- `TYPE-103` `NoSuchField` — *Error*. "type `T` has no field `f`". No suggestion.
- `TYPE-104` `NoSuchMethod` — *Error*. "type `T` has no method `m`". No suggestion. Raised for a user struct receiver and for a user ENUM receiver alike, including an enum with no `extend`/`impl` block at all (such an enum has no methods table, and used to pass unchecked and panic at runtime). A struct FIELD of function type is callable (`c.cb(4)`) and is not a method: a method of the same name wins, then a field, and only a name that is neither is `NoSuchMethod`. Calling a field that is not a function is `NoSuchMethod` with the method name `<call>` on the field's type. A primitive receiver (`int`, `double`, `bool`, `char`, the sized types) is the same: it has no native methods, so a method that is neither one an `extend` or `impl` block gave it nor a prelude method is `NoSuchMethod`, where it used to pass unchecked and panic at run time. A function without `self` is not called as a method either. Calling a value that is not a function is `TYPE-140`, not this code (it used to be this code, for a method named `<call>`).
- `TYPE-105` `TryOnNonFallible` — *Error*. "`?` requires a fallible type (`T!`), found `x`". No suggestion.
- `TYPE-106` `AwaitOnNonTask` — *Error*. "`await` requires `Task<T>`, found `x`". No suggestion.
- `TYPE-107` `CannotInferType` — *Error*. "cannot infer type — add an explicit type annotation". Suggestion passed through verbatim when the caller supplies one.
- `TYPE-108` `GenericArgCountMismatch` — *Error*. "`T` expects N type argument(s), found M". No suggestion. Also raised for a trait written with the wrong number of arguments: in an impl header (`impl Convert for X` with `trait Convert<T>`), in a bound on a type parameter (`T: Convert<int, int>`) and in a supertrait list, at the impl or at the trait's name in the bound. A prelude trait takes none, so `T: Eq<int>` is reported. A generic head written without its arguments in a trait impl (`impl Show for Box`, `impl Show for List`) and with the wrong number of them (`Box<int, int>`) is reported at the impl (S3e). Slice S6: also fires for the number of arguments of a `dyn Trait<..>` type.
- `TYPE-109` `UnknownVariant` — *Error*. "enum `E` has no variant `V`" — ENUM_RULES.md §5. Fires for both expression position (`Direction.Northeast`) and pattern position (a bad variant name, including the `{field}` form used when a struct-payload pattern names a field that isn't declared). No suggestion — the enum's real variant names are already visible at the declaration site. A name that is not a variant but IS an associated function declared in an `extend`/`impl` block (`Color.make()`) is not reported. An unknown name written as a call (`Color.nothing()`) is one diagnostic, reported against the whole call; the callee node stays silent so one typo is not shown twice.
- `TYPE-110` `VariantArityMismatch` — *Error*. "`E.V` expects N value(s), found M" — ENUM_RULES.md §5. Fires for tuple-payload arity mismatches at both construction (`Result.Ok(1, 2)`) and pattern (`Ok(a, b) => ...`) sites, and for a payload-shape mismatch entirely (a bare `Ok => ...` pattern against a tuple-payload variant, reported as expected-N-found-0). No suggestion — the fix is always "match the declared shape," visible at the enum declaration.
- `TYPE-111` `NonExhaustiveMatch` — *Error*. "match is not exhaustive — missing variant(s): ..." — ENUM_RULES.md §5. Pragmatic top-level-only coverage check (no nested-pattern usefulness analysis, unlike Rust's full decision-tree algorithm) — real and useful, not a stub. A guarded arm never counts toward coverage, since the guard can fail. Suggestion: add arms for the missing variant(s), or a wildcard `_ => ...` arm.
- `TYPE-112` `MixedDiscriminantAndPayload` — *Error*. "enum `E` mixes an explicit discriminant variant with a payload-carrying variant" — ENUM_RULES.md §3.2/§5. Checked once per enum in `collect_enum_sig`; matches Rust's own restriction rather than defining a combined runtime representation for a shape nobody asked for. Suggestion: use either explicit discriminants on every fieldless variant, or payload variants — not both in the same enum.
- `TYPE-113` `InlineListCapacityNotLiteral` — *Error*. "`InlineList.new(...)` requires a literal integer capacity" — DATASTRUCTURES.md §5. `InlineList<T>` is stack-checked and bounded, so its capacity has to be known at compile time — a variable or computed expression can't be used. Backfilled into this registry; existed in code before this entry did. Suggestion: write the capacity as a plain integer literal, e.g. `InlineList.new(64)`.
- `TYPE-114` `DerefOnNonReference` — *Error*. "`*`/`deref` requires a reference type (`&T`/`ref T`), found `{found}`" — MEMORY_MODEL.md §9. Fires when `*`/`deref` (the dual-spelling deref operators) are applied to a non-`Reference`-typed value. Backfilled into this registry; existed in code before this entry did.
- `TYPE-115` `InvalidFormatSpec` — *Error*. "`{spec_part}` in a format spec doesn't apply to type `{on_type}`" — docs/PRINT_FORMAT_RULES.md. Currently the only checked case is `.precision` outside Float/Double/Str (width/align/`?` apply to any type, since padding/truncation work on the rendered string regardless of what produced it). Fires from the same `infer_literal` walk that made interpolation holes get real type-checking at all for the first time — see that doc's "what this fixed along the way" section. Suggestion: drop `.precision`, or format a value of one of the three types it applies to.
- `TYPE-116` `UnknownDeriveTrait` — *Error*. "unknown derive trait `{trait_name}`", or "`@derive({trait_name})` is unnecessary — this is already automatic" for the three names that ARE recognized but never legitimately reach this error — docs/PRINT_FORMAT_RULES.md §6. Fires on `struct`/`enum` declarations from `check_derive_attrs` in `type_infer.rs`, called from `collect_struct_sig`/`collect_enum_sig`. One variant, three real cases: a genuinely unknown name; `Debug`/`Display` anywhere (both automatic for every struct/enum already — no `@derive` needed, ever); `PartialEq` specifically on an `enum` (an enum's `==` is already structural — `Value::equals`'s Enum arm predates this delivery). `PartialEq` on a `struct` is the one case that's actually accepted and does something (opts that struct's `==` into structural comparison, replacing the `Rc::ptr_eq` tier-consistent default) — see `Value::Struct::derives_partial_eq`. `trait_name` is a readable description of whatever was actually written, not necessarily a real identifier — a non-`Ident` arg (`@derive("PartialEq")`, `@derive(x = 1)`) reaches here too, deliberately not silently dropped. Suggestion: for the redundant three, drop the attribute; otherwise, "supported derive traits: `PartialEq`".
- `TYPE-120` `IntLiteralOutOfRange` — *Error*. "literal `{raw}{suffix}` is out of range for `{suffix}`" — sized-integer literal work (`ai/claude` session, see `docs/ubel.ebnf`'s `IntSuffix` production). Fires from `infer_literal` in `type_infer.rs` for a Rust-suffixed integer literal (`300u8`) — or an unsuffixed one auto-promoted to an implicit `u64` suffix past `i64::MAX`, see the lexer's own `handle_logos_token` — whose written magnitude doesn't fit the suffix's actual range. Matches Rust's own "literal out of range for" compile error on the same source rather than silently wrapping. The same code covers an *unsuffixed* literal whose context picked a type too narrow for it (`let x: u8 = 300`, `takes(256)` for a `u8` parameter, `Cell { v = 200 }` for an `i8` field, a `return 70000` from a `u16` function, a `300` pattern against a `u8` scrutinee); then the message is "literal `300` is out of range for `u8`" with no suffix repeated after the digits, a literal directly under unary `-` shows its sign (`-1` for `u32`), and the suggestion reads "use a value that fits `u8`, or give the binding a wider type". The error carries `inferred: true` and `negative` for that form. Merged literals are each checked, so one bad element in a list bound to `List<u8>` yields one diagnostic, not one per element. See `docs/PARKED_IDEAS.md`, "Unsuffixed integer literals". One deliberate special case, not a bug: a suffixed literal directly under a unary `-` (`-128i8`) checks against that type's full *signed* range, including its most-negative value, in `infer_expr_inner`'s `UnaryOp::Neg` arm — the same way Rust's own compiler treats a negated literal — so `-128i8` is accepted (`i8::MIN`) even though the raw digit text `128` alone exceeds `i8::MAX` (`127`). Suggestion: use a smaller value, drop the suffix, or pick a wider type.
- `TYPE-121` `TypeAliasCycle` — *Error*. "type alias `A` refers to itself, directly or through other aliases". Suggestion: an alias is just another name for a type, so it must end in a type that is not itself an alias of the same chain. Fires from `collect_alias_sigs` in `type_infer.rs`, which expands every `type` alias to a fixpoint before any other signature is collected; a round that makes no progress leaves aliases that can never finish. One diagnostic per alias that remains (`type A = A` is one; `type B = C  type C = B` is two), and an alias that merely does not depend on the cycle (`type D = int` beside it) is not reported. A cyclic alias expands to an unknown type, so its uses do not cascade into further errors. A wrong generic argument count in an alias target or at a use of an alias is `TYPE-108`.
- `TYPE-122` `NotATrait` — *Error*. "unknown trait `X`" when nothing is declared by the name, or "`X` is a struct, not a trait" (also enum, function, constant, static, type alias) when it names something else. Suggestion for the unknown case: declare it with `trait X { .. }`, or check the spelling. Fires for the name after `impl` in `impl X for T`, for each name in a bound (`fn f<T: X>`, and the parameters of a struct, an enum, a type alias, a method and a trait's method), once per declaration, at the parameter, and for each name in a supertrait list (`trait B: X`), at the name. The impl's own methods are not checked after it, so one wrong name is one diagnostic. Slice S6: also fires for the name in `dyn Name` when nothing is declared by it or it is not a trait.
- `TYPE-123` `TraitMethodMissing` — *Error*. "`T` does not implement `m`, which trait `Tr` requires". Suggestion: add `fn m(..)` to the impl, or give the method a default body in the trait. Reported once per missing method, at the `impl`. A method with a default body is never missing.
- `TYPE-124` `UnknownTraitMethod` — *Error*. "`m` is not a method of trait `Tr`". Suggestion: move it to an inherent `extend` block, or declare it in the trait. Reported at the method.
- `TYPE-125` `TraitMethodSignatureMismatch` — *Error*. "method `m` does not match trait `Tr`: expected `fn(self) int`, found `fn(self) string`". The trait's signature is compared with `Self` replaced by the implementing type, on the parameter count, each parameter type, the return type, whether the method takes `self`, whether it is `async`, and fallibility. An async method is written `async fn(self) Task<int>` in the message, and the word has to match in both directions: a plain method that returns a task does not implement an async one, and the other way round. A type that prints as unknown on either side matches, so an earlier error does not cascade. For a generic method the number of own generic parameters and the bounds on each (as a set, in any order, with the same trait arguments) are compared too, and the signature is written with them: `fn<U: Show>(self, U) U`. The parameter names do not matter. The mismatched method still counts as implemented, so it is not also reported as missing.
- `TYPE-126` `UnsatisfiedBound` — *Error*. "the trait `Tr` is not implemented for `T`". Suggestion: add `impl Tr for T { .. }`. Raised by a qualified call `Tr.m(value)` on a value whose type has no `impl Tr` (reported at the receiver argument), and wherever a bounded generic parameter is instantiated with a type that has no `impl Tr`: a call to a generic function (at the first argument whose declared type is the parameter), a call through a variable that holds one, a struct literal, an enum variant construction, an associated function on a generic struct, a type annotation naming a bounded struct or enum, a use of a type alias whose parameter has a bound (at the use), and a call to a method that bounds a parameter of its own (an instance call, an associated call, a call through a bounded type parameter and the qualified form, at the first argument whose declared type is that parameter). A type parameter satisfies a bound only when it is declared with that bound (a type parameter gets a different suggestion: declare the bound where the parameter is declared). An impl for a generic type is conditional on the bounds written on its parameters, so `Box<Plain>` has `Show` only when `Plain` does, and the same condition is reported at a method call on it, at a qualified call and wherever a bound is instantiated; a struct's own bound (`struct Need<T: Show>`) and a dictionary key's `Hash` must be restated on an impl parameter and are checked on a concrete argument (S3e). A type inside a reported type is written with its inference variables solved (`Box<Plain>`). Settled at the end of the body, so an integer literal is reported as `int`, and reported in source order; an argument whose type is never resolved is not reported. A value reached through a reference or ownership wrapper counts as the bare value. For a trait with parameters the type must have the trait with the bound's arguments, and a type has one impl, so an impl with other arguments does not meet the bound; the message names the arguments (\"the trait `Convert<string>` is not implemented for `Celsius`\"). The prelude traits are satisfied by the table in `docs/TRAITS_DESIGN.md` ("What S2a part 1 settled"): a `double` is not `Ord`, a struct is the traits it derives, a collection has none. A `Dictionary` key type must be `Hash`: reported at a `Dictionary<K, V>` annotation, at `Dictionary.new()`, and at the first key given to `set`, `get` or `contains_key` of a dictionary whose key type is not written anywhere; once per line and key type; an alias is checked where it is used, not where it is declared. Slice S6: also fires where a value is coerced to a `dyn Trait` and its type does not implement the trait: a `let` with a written type, an argument, a return, an assignment, a field, an element handed to `push`, `set`, `enqueue` or `Dictionary.set`, an element of an array literal, and `x as dyn Trait`. The arguments of the trait are checked as for a bound.
- `TYPE-127` `AmbiguousTraitMethod` — *Error*. "method `m` on `T` is supplied by more than one trait (`A`, `B`)". Suggestion: name the trait, `A.m(value)`. Fires on an unqualified call when two or more traits supply the name to the type and the type has no inherent method of that name. An inherent method of the name removes the ambiguity however many traits supply it. Also raised for a call through a type parameter bounded by two traits that both declare the method.
- `TYPE-128` `OverlappingImpl` — *Error*. "`Tr` is implemented for `T` more than once". The second impl is skipped, so its methods are not also checked. A type has one impl of a trait: a second impl with other type arguments (`Convert<int>` and `Convert<string>` for the same type) is this error too. Also raised for a hand-written impl of a prelude trait on a struct that already derives it (`@derive(PartialEq)` together with `impl PartialEq for T`), at the impl: the derive is the first source and the impl is skipped. For a primitive, a tuple or an array (S3d) the message ends with the reason in brackets: the type already implements the prelude trait natively (`Eq` for `int`), or two types are one kind of value at run time and a call cannot tell them apart (`int` and `long`, two tuples with the same number of elements, two array types, an array and a `List<T>`), and the note names the first type. For a generic type (S3e) a trait has one impl per head whatever the arguments, so `impl Show for Box<int>` with `impl Show for Box<string>`, a generic and a concrete impl of one trait, and two impls for `List` with other element types are this error, the type is written as the impl writes it (`Box<string>`), and the note says that generics are erased at run time. An operator trait (S5c) is the exception to one impl per type: a type has one impl per kind of right operand, so the overlap is two impls whose right operands are one kind of value at run time (`Mul<double, V>` twice, `Box<int>` with `Box<double>` as right operands, a number on the left written for `int` and for `long`), and the note says so; a unary operator trait (`Neg`, `BitNot`) has one impl.
- `TYPE-129` `UnsupportedTraitFeature` — *Error*. "<feature> is not supported yet". A trait construct that parses but is not built, reported so it is never silently ignored: "an associated type" (S3), "implementing a trait for a type that is not a struct, an enum, a primitive, a tuple, an array, a List, a Dictionary, a Queue, a Stack or an InlineList" and the same for "extending" (a `Set`, a slice or a function type), "implementing a trait for an optional, a fallible or a task type, which are transparent wrappers" (and "extending"), "implementing a trait for a Pool or a Handle" (and "extending"), "a blanket impl (a type parameter as the impl target)", "an impl target that repeats a type parameter or nests one inside another type", "an impl type parameter that the target type does not use", "implementing a prelude trait by hand for a collection", "implementing `Display` by hand for a collection" and "implementing `Display` by hand for a built-in type" (S5a: only a struct or an enum can have a hand-written `Display`, because the runtime prints every other value itself and would never call the impl; a scalar is `TYPE-128` instead), "implementing `Iterator` by hand for a built-in type" (S5b: only a struct or an enum can have a hand-written `Iterator`, because a `for` loop walks every other value itself and would never call the impl; no scalar satisfies `Iterator` natively, so a scalar is this error too), "an `Iterator` over optional items" (S5b: `next` returns `null` to end the loop, so an optional item could not be told from the end; reported at the impl, and at the `for` loop when an item becomes optional through a generic argument or a bound) "implementing an operator trait for a built-in left operand other than a number or a string with a struct or an enum as the right operand" (S5c: the run time applies an operator to a built-in value itself and would never call the impl; `impl Mul<Vec2, Vec2> for double` is allowed, `impl Add<int, int> for int`, a collection and a tuple are this error), "an operator impl whose right operand is a bare type parameter" (S5c: impls of one operator trait are told apart by the right operand's run-time kind, which a type parameter does not have), "implementing Index or IndexSet for a built-in type" (S5d: a `List`, an array, a `Dictionary`, a string or a tuple is indexed by the run time itself, which would never call the impl; every built-in left operand is this error for these two traits, a number with a struct index included) and "an inherent method with the name of one that another block already gives the same type" (S3e: one inherent definition of a name per generic head and per run-time kind, which also covers `extend int` and `extend long`; reported at the second method). Each is removed from this list by the slice that builds it. A bound on a type alias parameter and a bound on a method's own generic parameter were reported this way until S3c. Slice S6: an `impl` for a `dyn` type is this error too, and so is an `extend` of one.
- `TYPE-130` `MethodOnUnboundedParam` — *Error*. "cannot call `m` on a value of type parameter `T`: it has no trait bound". Suggestion: declare a bound that provides `m`, as in `<T: SomeTrait>`. Fires for a method call whose receiver has a type parameter's type and no bound is in force for it: in a generic function, in a method of a generic struct, in an `extend` or `impl` block on a generic struct, where the declaration's parameter names are used, and on a parameter a method declares itself. Reported at the callee, once per call. A parameter that has bounds, none of which declares the method, is `TYPE-104` instead. Replaces a run-time panic, "no method `m` on `int`", for an argument type that lacks the method.
- `TYPE-131` `OperatorNeedsBound` — *Error*. "`<op>` on a value of type parameter `T` needs a `<Trait>` bound". Suggestion: declare the bound, as in `<T: PartialEq>`. Fires for `==` and `!=` on a value whose type is a type parameter without `PartialEq` in force, and for `<`, `<=`, `>` and `>=` without `PartialOrd` (a bound of `Eq` or `Ord` implies them), in a generic function, in a method of a generic struct and on a parameter a method declares itself. Reported at the expression, once per operator. Operators on a concrete type are not checked here. Slice S5c adds the arithmetic and bitwise operators (`+ - * / % & | ^ << >>`), unary `-` and `~`, and the compound assignments (`+=` and the rest), on a value of a type parameter that has no bound of the operator's trait (`Add`, `Sub`, `Mul`, `Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr`, `Neg`, `BitNot`); the suggestion then shows the bound with its arguments, as in `<T: Add<T, T>>` or `<T: Neg<T>>`. A parameter that has a bound of the trait with another right operand gets `TYPE-136` instead. Before S5c such an operator passed sema and worked only for numbers and strings. Slice S5d adds indexing, `a[i]` and `a[i] = v`, on a value of a type parameter with no `Index` (or `IndexSet`) bound, with the suggestion `<T: Index<Idx, Out>>` or `<T: IndexSet<Idx, Val>>`; a read bound does not allow a write.
- `TYPE-132` `MissingSupertraitImpl` — *Error*. "`impl Ord for T` needs `PartialOrd`, which `T` does not implement". Suggestion: add `@derive(PartialOrd)` or `impl PartialOrd for T { .. }` when the missing trait is one that can be derived, otherwise `impl X for T { .. }`. Fires for an impl of any trait whose supertrait the type lacks. For the prelude, `impl Ord` needs `PartialOrd` and `Eq` (so `PartialEq`), `impl PartialOrd` and `impl Eq` need `PartialEq`, `impl Hash` needs `Eq`. For a trait written `trait B: A`, `impl B` needs `A` and everything `A` builds on. A derive or a hand-written impl satisfies a supertrait. Reported at the impl, once per impl, for the first missing supertrait in the chain (the trait's supertraits in the order written, then theirs level by level).
- `TYPE-133` `SupertraitCycle` — *Error*. "trait `A` is its own supertrait: A -> B -> A". Suggestion: a supertrait is required by the trait that builds on it, so the chain of `: ...` links must end; remove one of them. Fires once per cycle among supertrait lists (`trait A: A`, or `trait A: B` with `trait B: A`), at the supertrait name that closes the cycle. A trait that only leads into a cycle is not reported, and a diamond is not a cycle.
- `TYPE-134` `ConflictingBounds` — *Error*. "`T` is bounded by both `Convert<int>` and `Convert<string>`, and no type implements both". Suggestion: a type has one impl of `Convert`, so a parameter can be bounded by it once; keep one of the two. Fires for two bounds on one type parameter that apply the same trait to different arguments, at the second bound. The first stays in force, so a body using the parameter and a call meeting the bound are not also reported. The same trait with the same arguments twice is one bound and is not reported. An operator trait (S5c) is the exception: a parameter can be bounded once per right operand (`T: Mul<double, T> + Mul<T, T>`), the conflict is one right operand with two results (`T: Add<T, T> + Add<T, int>`), and the suggestion then says a parameter can be bounded once per right operand.
- `TYPE-135` `NotIterable` — *Error*. "cannot iterate over a value of type `int`". Fires for a `for` loop whose iterable has a type the run time cannot walk, at the iterable. A loop walks a `List` or array, a `Queue` (front to back), a `Stack` (bottom to top, as it prints), a `Dictionary` (`(key, value)` pairs in insertion order), an `InlineList`, a `Pool`, a string, a tuple, a range, a struct or enum that implements the prelude's `Iterator<T>`, and a type parameter bounded by it; ownership and reference wrappers, `T?` and `T!` are looked through. An integer literal, a scalar, a function, a `Linqerizer`, a struct or enum with no `Iterator` impl and an unbounded type parameter are this error; a value whose type is not known yet, and one that already failed, are not. The suggestion depends on the iterable: for a struct or an enum, add `impl Iterator<Item> for T { fn next(self) Item? { .. } }` or iterate one of its collection fields; for a type parameter (the message then reads "cannot iterate over a value of type parameter `T`: it has no `Iterator` bound"), declare a bound as in `<T: Iterator<Item>>`; otherwise the list of what a `for` loop walks. Each of these used to pass sema and panic when the loop ran (S5b). Slice S6: a `dyn` that does not stand for `Iterator<T>` is not iterable either; the suggestion does not offer an `impl` for the `dyn` type.
- `TYPE-136` `OperatorNotImplemented` — *Error*. "cannot apply `*` to `Vec2` and `Vec2`: no `Mul<R, Out>` impl for this pair"; for a unary operator, "cannot apply `-` to a value of type `V`: no `Neg<Out>` impl". Fires, at the expression and once per expression, for an arithmetic or bitwise operator, a unary `-` or `~` or a compound assignment whose left operand is a struct or an enum with no impl of the operator's trait for this kind of right operand, whose left operand is a number or a string and whose right operand is a struct or an enum with no `impl Mul<V, Out> for double`, or whose left operand is a type parameter with a bound of the trait for another right operand only. The suggestion depends on what the left type has: with no impl of the trait, add `impl Sub<Vec2, Out> for Vec2 { fn sub(self, rhs: Vec2) Out { .. } }`; with some, "`*` on `Vec2` is implemented with double, Vec2; add `impl Mul<string, Out> for Vec2 { .. }` for `string`, or use one of those"; for a unary operator, add `impl Neg<Out> for V { fn neg(self) Out { .. } }`. An integer literal is written `int` and fits an integer impl only. A value whose type is not known yet, and one that already failed, are not errors, and two numbers or two strings are never checked here: the run time does that arithmetic. Each of these used to pass sema and panic when the operator ran (S5c). Slice S5d adds the index traits: `a[i]` on a struct or an enum with no `Index<Idx, Out>` impl for this kind of index ("cannot index `Grid` with `double`: no `Index<Idx, Out>` impl for this index", suggestion `add `impl Index<double, Out> for Grid { fn index(self, idx: double) Out { .. } }``, or the kinds the type is indexed with), and `a[i] = v` or `a[i] += v` with no `IndexSet<Idx, Val>` impl ("cannot assign through an index of `Ro` with `int`: no `IndexSet<Idx, Val>` impl for this index"). A compound assignment through an index needs both, and the read is reported first. Slice S6: an operator on a `dyn` of an operator trait is checked against the arguments of that trait, so a wrong right operand is this error.
- `TYPE-137` `NotIndexable` — *Error*. "cannot index a value of type `Queue<int>`"; for an assignment, "cannot assign through an index of a value of type `string`". Fires, at the expression, for an index of a value the run time cannot index (a number, a `bool`, a `Queue`, a `Stack`, a `Set`, a `Pool`, a function) and for an assignment through the index of a string or a tuple, which are read only. The suggestion lists what can be indexed (a `List`, an array, a `Dictionary`, a `string`, a tuple, a struct or an enum that implements `Index<Idx, Out>`) or assigned through (a `List`, an array, a `Dictionary`, a struct or an enum that implements `IndexSet<Idx, Val>`). A value whose type is not known yet, one that already failed, and a struct or a type parameter (they get `TYPE-136` and `TYPE-131`) are not this error. The index itself is checked with the ordinary mismatch: a `List`, array, slice, `InlineList`, string or tuple needs an `int` (`TYPE-101`, "expected `int`, found `string`"), a `Dictionary` its key type. Each of these used to pass sema and panic when the index ran (S5d).
- `TYPE-138` `NotObjectSafe` — *Error*. "the trait `Animal` cannot be used as `dyn Animal`: `Animal.kind` has no `self` receiver". Fires, at the written `dyn Trait` type and once per written type, when the trait or a trait it builds on has a method with no `self` receiver, a method with generic parameters of its own, or a method that mentions `Self` in a parameter or the result (nested too, as in `List<Self>`). One diagnostic lists every offending method as `Trait.method`, separated by semicolons. The check runs once the methods of the trait are collected, so a trait declared below the code that names it is checked too. Of the prelude, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Clone` and `Hash` are not object safe; `Display`, `Iterator<T>`, the operator traits, `Index` and `IndexSet` are. Suggestion: a trait can be `dyn` when every method takes `self`, has no generic parameters of its own and does not mention `Self` outside the receiver; move the other methods to a separate trait. Rust's rule, chosen over a subset of callable methods (slice S6).
- `TYPE-139` `OperatorNotSupported` — *Error*. "operator `+` is not defined for `List<int>`". A built-in operator applied to a built-in type it is not defined for: `[1] + [2]`, `true & false`, `1.5 & 2.5`, `-x` for an unsigned `x` (`-5u8` too), `~true`, and the compound forms (`a += [2]`, named as written). The table is in `sema/type_infer/builtin_ops.rs`: `+` takes every number and a string with a string, `-` `*` `/` `%` take every number, `&` `|` `^` `<<` `>>` and unary `~` take every integer type, unary `-` takes every signed integer and every float. A user type is checked through its operator trait instead (`TYPE-136`), and a type that is not settled yet (a variable, a type parameter, a `dyn`) is never reported here. The result of the bad operation is `unknown`, so nothing built on it reports again. Suggestion by operator: `+` "works on numbers, and on a string with a string", `&` and `|` on a `bool` "for booleans use `and` and `or`", an unsigned negation "an unsigned integer has no negative; use a signed type", `-` `*` `/` `%` "`-` works on numbers", the rest "works on integers". Unary `!` is not this code: it needs a `bool`, and a mismatch is `TYPE-101`.
- `TYPE-140` `NotCallable` — *Error*. "cannot call a value of type `int`". The callee of a call has a type that is never a function: a number, a string, a collection, a tuple, a struct value, an unsuffixed integer literal (`n()` after `let n = 5`). Raised in `call_return_type` for every settled type, and by `check_callable` for the integer literal, whose type is a variable until something fixes it. Suggestion: "only a function, a closure, a method or an enum variant can be called". Before this code it was `TYPE-104` for a method named `<call>`, and an integer literal was not reported at all.
- `TYPE-141` `TupleIndexOutOfRange` — *Error*. "tuple index 5 is out of range for `(int, int)`, which has 2 element(s)". A literal index (`t[5]`, `(1, 2)[5]`, `t[-1]`) past the end of a tuple, whose size is part of its type. Suggestion "the valid indexes are 0 to 1" ("an empty tuple has no elements" for `()`). A computed index is checked when it runs, and a list is not a tuple: its index is a run-time check.
- `TYPE-142` `NotAStruct` — *Error*. "`Score` is an alias for `int`, which is not a struct or an enum". A struct literal written with the name of an alias whose target is neither; an alias of a struct is seen through (`type P = Point`, `P { x = 1 }`). The fields of the literal are still checked. Suggestion: "a struct literal needs the name of a struct; write a value of `int` directly, or alias a struct".
- `TYPE-143` `AwaitOutsideAsync` — *Error*. "`await` is only valid inside an async function or an async block". An `await` in a plain function, in a method that is not async, in a constant or static initializer, or inside a plain lambda (even one written in an async function: `await` does not reach through a closure). Raised by type inference from a flag it keeps for the body it is checking; one report per `await`. No suggestion.
- `TYPE-144` `AsyncReturnNotTask` — *Error*. "an async function returns `Task<T>`, found `int`". An `async fn` whose declared result is not a `Task<T>`, written at the function (`async fn f() int`, `async fn f() void`, `Task<int>!`). The declared type is `Task<T>` and the body returns `T`; with no declared result, `async fn f()` is `Task<void>` and is fine. `Task<int!>`, a task that yields a fallible value, is fine. One report per function, at the signature, and for the signature of an async trait method at the method name. No suggestion.
- `TYPE-145` `MarkerImplField` — *Error*. "`impl Send for Holder`: field `cell` has type `Shared<int>`, which is not `Send`". An `impl Send` or `impl Sync` for a struct or an enum where a field of the struct, or a positional or named field of a variant, has a type without that marker (`marker_status`). Raised by `check_marker_impls` once the impls are registered, at the impl. An impl for a generic type is read in its own scope, so a `T` has the marker only through a bound the impl wrote. Only the first failing part is named, as `field `x``, `field 0 of variant `V`` or `field `x` of variant `V``. An `unsafe impl` is not checked, and an impl that registration refused (`TYPE-128`, `TYPE-129`) is not checked again. Suggestion: "give the field a type that is `Send`, or, if the type is sound to use that way, write `unsafe impl Send for ...` (trusted, not checked)".
- `TYPE-146` `UnsafeImplNotMarker` — *Error*. "`unsafe impl` is only for `Send` and `Sync`, found an impl of `Show`" (or "found an inherent impl"). An `unsafe impl` of any trait but the prelude's `Send` or `Sync`, or of no trait. A program that declares its own `Send` keeps it as an ordinary trait, so an `unsafe impl` of it is this error. The impl is still read as an ordinary impl. Raised by `check_marker_impls`. Suggestion: "drop `unsafe`: an impl of any other trait is checked like every impl".
- `TYPE-147` `TaskNotSend` — *Error*. "`Task.spawn` needs a task that is `Send`, but argument 1 of `take` has type `Shared<int>`, which is not `Send`". `Task.spawn(task)` where the receiver, an argument or the result of the task, or a name an `async { }` block takes from outside, is not `Send` (`marker_status`), or where the task is not known to have been built by an async call or an `async { }` block (`task_origins_of`). Raised once for each spawn by `check_spawn_send`, at the spawn, naming the first value that fails. The reason is one of `argument N of `f` has type `T`, which is not `Send``, `the receiver of `m` ...`, `the captured `x` ...`, `the result of `f` ...`, `this task is not known to be `Send`: ...` or `the task `t` is not known to be `Send`: ...`. A task that is only awaited is never checked, and a program that declares its own `Send` is not checked. A call of an async trait method is read like a call of an async function wherever it resolves: through a bound or a `dyn`, by the qualified form `Tr.m(v)`, on a type that implements the method and on a built-in type. A type parameter is `Send` through a `Send` bound and a `dyn` through `Send` among the traits of its trait (a supertrait), so the reason names `T` or `dyn Job` as written. When the part that fails is a type parameter or a `dyn`, the suggestion is "give the type parameter a `Send` bound (`T: Send`), give the trait of a `dyn` `Send` as a supertrait (`trait Job: Send`), or build the task where it is spawned: `Task.spawn(work(x))`" (`TaskNotSend.bound`). Suggestion: "make everything the task takes `Send` (an `impl Send` for a struct or an enum), or build the task where it is spawned: `Task.spawn(work(x))`". For `s.spawn(task)` of a `Task.scope()` the same check runs as `check_scoped_spawn_send` and the error has `scoped: true`: the sentence starts with "`s.spawn` needs a task that is `Send` or only borrows shared data of a `Sync` type, but", and an argument may also be a shared borrow `&x` of a value whose type is `Sync` (`marker_status("Sync", ..)`). A mutable borrow (`argument N of `f` is a mutable borrow, `&mut T`, and a task of a scope can borrow only shared data`), a borrow of a type that is not `Sync` (`argument N of `f` borrows `T`, which is not `Sync``) and a borrow in a task that was not built in the spawn itself (`argument N of `f` is a borrow, `&T`, and a borrow can go into a task only where the task is built, as in `s.spawn(work(&x))``) are refused. The suggestion of a scoped spawn is "make everything the task takes `Send` (an `impl Send` for a struct or an enum), borrow only shared data (`&x`) of a `Sync` type, or build the task where it is spawned: `s.spawn(work(&x))`".
- `TYPE-148` `SyncSharedNotSend` — *Error*. "`SyncShared.new` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`". `SyncShared.new(v)` or `SyncShared.store(w, v)` of a value for which `marker_status("Send", ..)` is `Some(false)`, because the cell keeps plain data and a value that cannot cross to a task cannot be kept. Raised once for each call by `check_sync_shared_send` (`sema/type_infer/sync_shared.rs`), and `what` is `new` or `store`. A type that is not resolved at the call is let through (the run time refuses what cannot be copied), and a program that declares its own `Send` is not checked. Suggestion: "a `SyncShared` holds plain data: put a value in that is `Send` (an `impl Send` for a struct or an enum), or share the value some other way".
- `TYPE-149` `AtomicNotScalar` — *Error*. "an `Atomic` holds an integer or a `bool`, not `string`". `Atomic.new(v)` or an `Atomic<T>` written as a type, with a `T` that is settled and is neither an integer type nor `bool`. Raised once for each place by `check_atomic_element` (`sema/type_infer/atomics.rs`). A type parameter or a type that is not settled yet is let through, and the run time refuses what an atomic cannot hold. Suggestion: "an `Atomic` is for a counter, an index or a flag; use a `SyncShared<T>` for any other value".
- `TYPE-150` `AtomicOrderNotAllowed` — *Error*. "`load` does not take `MemoryOrder.Release`". An atomic operation with a `MemoryOrder` written as `MemoryOrder.X` that it does not accept: a load with `Release` or `AcqRel`, a store with `Acquire` or `AcqRel`. Every ordering is accepted by `swap`, `compare_exchange` and the `fetch_*` operations. An ordering that came from a variable is checked when the program runs. Suggestion: "a load takes `Relaxed`, `Acquire` or `SeqCst`, a store takes `Relaxed`, `Release` or `SeqCst`, and the other operations take every ordering".
- `TYPE-151` `LockNotSend` — *Error*. "`Mutex.new` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`". `Mutex.new(v)` or `RwLock.new(v)` of a value for which `marker_status("Send", ..)` is `Some(false)`, because the lock keeps plain data. Raised once for each call by `check_lock_send` (`sema/type_infer/locks.rs`), and `what` is `Mutex.new` or `RwLock.new`. A type that is not resolved at the call is let through, and a program that declares its own `Send` is not checked. Suggestion: "a lock holds plain data: put a value in that is `Send` (an `impl Send` for a struct or an enum), or share the value some other way".
- `TYPE-152` `GuardNotInUsing` — *Error*. "`lock` gives a lock guard, which has to be bound by `using`, or the lock is never let go". A call of `lock`, `read`, `write`, `try_lock`, `try_read`, `try_write` or a `*_timeout` form on a `Mutex` or a `RwLock` (and `try_lock` on an `AsyncMutex`), or an `await` of `m.lock()` or `m.lock_timeout(d)` on an `AsyncMutex`, whose span is not the initializer of a `using` binding (`using_inits`). The help names the call: `m.lock_timeout(d)`, `rw.try_read()`, `await m.lock()`. Suggestion: "bind the guard with `using`: `using let g = m.lock() { ... }`".
- `TYPE-153` `WriteThroughReadGuard` — *Error*. "cannot write through a `RwLockReadGuard<C>`: a read guard only reads". An assignment, a compound assignment or an element assignment whose place starts at a name bound to a read guard, or passes through a read guard kept in a field, a list, a dictionary or a tuple (`r.n = 5`, `r.n += 1`, `r.items[0] = 2`, `*r = v`, and `h.g.n = 5` where `h.g` is a read guard). Replacing the guard itself (`h = r`, `h.g = r`) is not a write through it. Suggestion: "take `rw.write()` for a guard that can change the contents".
- `TYPE-154` `GuardAcrossAwait` — *Error*. "a lock guard is held across `await`: the task can resume on another thread while the lock stays held". An `await` inside a `using` block that binds a guard (`guards_live`); a closure or an async block written inside the block starts with none. A guard of an `AsyncMutex` is not counted: it may stay held across an `await`. Suggestion: "end the `using` block before the `await`, and take the lock again after it".
- `TYPE-155` `ChannelNotSend` — *Error*. "`Channel.send` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`". The argument of a `send` on a `Channel<T>` whose type is known and is not `Send` (`marker_status("Send", ty) == Some(false)`); a type that is not settled yet is let through, and the run time refuses a value that cannot be copied. Suggestion: "a channel copies what it carries: send a value that is `Send` (an `impl Send` for a struct or an enum), or send a handle that is shared, such as a `SyncShared`".
- `TYPE-156` `ScopeNotInUsing` — *Error*. "`Task.scope()` opens a scope, which has to be bound by `using`, or nothing waits for its tasks". A call of `Task.scope()` whose span is not the initializer of a `using` binding (`using_inits`). Raised once for each call by `infer_task_namespace_call` (`sema/type_infer/scopes.rs`). Suggestion: "bind the scope with `using`: `using let s = Task.scope() { ... }`".
- `TYPE-157` `ScopeBorrowConflict` — *Error*. "cannot write to `x.n` while a task of this scope borrows it: the task may still be reading it until the block ends". In the block of `using let s = Task.scope() { .. }`, a place that starts at a name that an `s.spawn(..)` borrows with `&x` (written inside the arguments of the spawn) is written to (`x = ..`, `x.n = ..`, `x[i] = ..` and the compound forms) or borrowed with `&mut`, after the spawn, or anywhere in the loop when the spawn is inside a loop of the block. `action` is `write to` or `mutably borrow` and `place` is the place as written. Raised once for each such access, in every tier, by `check_scope_borrows` (`sema/type_infer/scope_borrows.rs`), which reads the block in order and does not use the control-flow graph of the LOW borrow checker. What an access inside the arguments of a spawn does is not counted. Not seen: a method that changes the value (`x.push(1)`), a change after the block, and a borrow that is not written in the arguments of a spawn (a task built earlier that carries a borrow is `TYPE-147`). Suggestion: "change the data after the block, or give the task a copy (`s.spawn(work(x))` instead of `s.spawn(work(&x))`)".
- `TYPE-158` `MissingField` - *Error*. "missing required field `name` in initializer for `User`". Raised when a struct literal omits a field that has no default initializer expression. Fields with `= expr` defaults may be omitted and are evaluated per construction site in module scope. Suggestion: "add `name = ...` or declare a default value on `User.name`".
- `TYPE-159` `InvalidCast` - *Error*. "cannot cast `int` to `bool` with `as`". Raised when `as` cannot
  give a value of the target type: it would stop the program, or hand the old value on under the new
  type. Judged after inference (`sema/type_infer/casts.rs`). Legal: a number to a number; `bool` and
  `char` to an integer; `u8`, or a literal from 0 to 255, to `char`; `string` to an integer (parsed, and
  stops the program on bad text); any value to `string`; a value to a trait object, and a trait object
  to one of a supertrait; the same through `?`. A cast with a `Ptr` or `extern type` handle on one side
  and a number, `bool` or pointer on the other is left to the native backend.

**TIER-0xx**
- `TIER-001` `ArenaInWrongTier` — *Error*. "`with arena` is only valid in `@tier(mid)`; this function is `@tier(x)`". Suggestion: annotate with `@tier(mid)` or remove the arena block.
- `TIER-002` — *Retired.* Was `AwaitInWrongTier`: "`await` is only valid in `@tier(high)`; this function is `@tier(x)`". `await` and `async fn` are legal in every tier since AS2 (2026-11-17). What an `await` needs now is an async context, which is `TYPE-143`. The number is not reused.
- `TIER-003` — *Retired.* Was `AsyncFunctionNotHigh`: "async functions must be `@tier(high)`; this function is `@tier(x)`". An `async fn` is legal in every tier since AS2. `async` on a trait method was an error until AS7, as `PARSE-004`, and is accepted now. The number is not reused.
- `TIER-004` `ArenaRefEscapesBoundary` — *Error*. "value of type `T` is scoped to a `with arena(...)` block and cannot outlive it". Suggestion: copy the data out before the block ends, or restructure with the callback pattern instead of returning/storing the arena-scoped value directly.
- `TIER-005` `IllegalTierCall` — *Error*. "`@tier(caller)` code cannot call `@tier(callee)` function `name`". Suggestion (HIGH-caller case only): wrap the LOW-tier logic in a MID-tier function. Raised for a call by name (`tier_check.rs`) and, since slice S4a, for a call that resolves to a method written in source: `value.method()`, `Type.assoc()` and a method of a built-in type given by `extend` or `impl` (`check_method_tier` in `type_infer.rs`, which has the receiver types the tier pass lacks). `name` is then the method name and the callee tier is the tier written for the method (`docs/PARSER_RULES.md` 5.11). Both routes use `tier_call_forbidden`, so the rule cannot differ. It also covers a call through a trait bound (`t.f()` with `T: Trait`), a qualified call (`Trait.f(v)`) and a call to a trait default method, each against the tier the trait declares for the method (slice S4b); a call to an `impl Trait for Type` method on a concrete receiver uses the tier the impl method has, which `TIER-016` keeps equal to the trait's. A method with no source declaration (a built-in method, a derived or native prelude method) has no tier and is never reported. Because this check runs in type inference, its errors stop the pipeline before the later passes, so a by-name `TIER-005` in a method body is reported only once the call errors are fixed.
- `TIER-006` `MidReturnContainsArenaRef` — *Error*. "return type `T` contains an arena-lifetime reference; this makes the function uncallable from `@tier(high)`". No suggestion.
- `TIER-007` — *Retired.* Was `LinqInWrongTier`: "LINQ query expressions are only valid in `@tier(high)`; this function is `@tier(x)`". LINQ query-comprehension syntax (`from x in ... where ... select ...`) was fully wired end-to-end — parser, name resolution, type inference, tier checking, interpreter — but eager, hardcoded to `List` only, `groupby` was an unimplemented no-op, and it had zero fixture coverage. Removed outright rather than kept alongside `Linqerizer<T>` (a real value/type with chainable, lazy query methods) to avoid two divergent implementations of the same idea. Per this section's own rule above, `TIER-007` is retired, not reassigned.
- `TIER-008` `MethodInWrongTier` — *Error*. "`.method()` is only valid in `@tier(high)`; this function is `@tier(x)`" — MEMORY_MODEL.md §8, same shape as the retired `AwaitInWrongTier` but keyed by method name via `instance::is_high_only` rather than a dedicated keyword. Suggestion: move the call to a `@tier(high)` function, or avoid the method in `@tier(mid)`/`@tier(low)` code. Every `HIGH_ONLY` registry is empty today — real, consulted infrastructure, not currently flagging anything.
- `TIER-009` `CollectionConstructionInLowTier` — *Error*. "`Collection.new()` is not yet supported in `@tier(low)` — LOW tier's memory model (move semantics + borrow checker) hasn't been built yet" — MEMORY_MODEL.md §9. Fires for `List`/`Dictionary`/`Queue`/`Stack` construction inside a `@tier(low)` function, at the same site `type_infer.rs` already resolves `builtin_constructor_type`. Emit-and-continue, same non-fatal pattern as `ArenaInWrongTier`/`MethodInWrongTier` — chosen deliberately over returning `Unknown`, so one bad constructor call doesn't cascade spurious errors through the rest of the function. Suggestion: construct the collection in a `@tier(mid)` or `@tier(high)` function instead, or restructure to receive it as a parameter.
- `TIER-010` `PoolInWrongTier` — *Error*. "`with pool<T>(count)` is only valid in `@tier(mid)`; this function is `@tier(x)`" — MEMORY_MODEL.md §10, exact same rule and call site as `ArenaInWrongTier`. Suggestion: move the pool block to a `@tier(mid)` function.
- `TIER-011` `PoolRefEscapesBoundary` — *Error*. "value of type `&pool T` is scoped to a `with pool<T>(count) { }` block and cannot outlive it" — MEMORY_MODEL.md §10, same escape-boundary mechanism as `ArenaRefEscapesBoundary` (`check_assign_arena_escape`/`scope_mismatch_side`, generalized to check both scope kinds off one shared comparison, branching only at the report call so the wording stays accurate). Applies to `Pool<T>` itself and to anything acquired from it (`Handle<T>` results are re-wrapped in the receiver's own `PoolRef`, same as every other allocating instance method). Suggestion: copy the data out before the block ends, or restructure with the callback pattern.
- `TIER-012` `MidReturnContainsPoolRef` — *Error*. "MID-tier function's return type contains a pool-lifetime reference" — MEMORY_MODEL.md §10, generalized from `MidReturnContainsArenaRef` alongside `scope_ref_kind`. Like its arena counterpart, real consulted infrastructure that can't currently be *triggered* by any writable fixture — there's no surface syntax yet to write `Pool<T>` as an explicit return-type annotation (§10's "Known gap"), so the reachable path for this exact mistake is the escape-boundary check via assignment instead.
- `TIER-013` `PoolConstructedOutsideBlock` — *Error*. "`Pool.new()` requires an enclosing `with pool<T>(count) { }` block" — MEMORY_MODEL.md §10. Unlike every other builtin constructor, `Pool.new()` has no generic argument of its own to infer element type or capacity from; it reads both from `current_pool()`, which is `None` outside any pool block. Suggestion: call `Pool.new()` inside a `with pool<T>(count) { }` block.
- `TIER-014` `OwnershipWrapperOutsideLowTier` — *Error*. "`{Unique|Shared}.new()` is only valid in `@tier(low)`; this function is `@tier({actual})`" — MEMORY_MODEL.md §9. The deliberate *inverse* of `TIER-009`: `List`/`Dictionary`/`Queue`/`Stack` are banned *inside* LOW tier because LOW has no memory model of its own; `Unique`/`Shared` now *are* that memory model, so construction is banned everywhere *except* LOW tier. `SyncShared.new` is exempt since AS4c, because it is the handle that is shared on purpose; it is checked for `Send` instead (`TYPE-148`). Fires at the same `Namespace.new(value)` call site `type_infer.rs` special-cases these three at, alongside the `TYPE-102` arg-count check. A HIGH/MID-tier function may still *receive* a `Unique<T>` value as a parameter — only construction is restricted. Suggestion: annotate the function `@tier(low)`, or receive the value as a parameter from LOW-tier code instead.
- `TIER-015` `StaticAccessOutsideHigh` — *Error*. "the static `x` can only be used from `@tier(high)` code; this function is `@tier(actual)`". Suggestion: read the static in a `@tier(high)` function and pass the value in as a parameter, or return a result for a `@tier(high)` caller to store. Fires in `tier_check.rs` for every identifier that resolves to a `static` (a read, an assignment target, a `$"{x}"` interpolation hole, a lambda body) inside a `@tier(mid)` or `@tier(low)` function or method. A static is a GC-tier mutable global shared by every function; arena and manual-ownership code has no sound way to hold a reference into it. A static's own initializer is checked as HIGH code.
- `TIER-016` `TraitMethodTierMismatch` — *Error*. "method `m` in `impl Trait for Type` is `@tier(a)`, but trait `Trait` declares it `@tier(b)`". Suggestion: remove the tier written for the method (on it, on its `impl`, or on a tier block around it) to take the trait's tier, or write `@tier(b)`. Fires in `type_infer.rs` when a trait impl is registered, once per method, at the impl method's span. A trait method's tier is its own `@tier`, otherwise the trait's, otherwise `HIGH` (`docs/PARSER_RULES.md` 5.11); an impl method has to equal it exactly, because a call through a bound is checked against the trait's tier and the impl is not known there. A tier the impl does not write is the trait's (so only a written tier can mismatch), and the impl body is checked at that tier. The six prelude traits are `@tier(low)`, so a hand-written impl of one has to be `LOW` and its body may call only `LOW` code, read no `static` (`TIER-015`) and build no collection (`TIER-009`). A mismatched method is still called at the tier it has, so a call from a caller above that tier is reported as well (`TIER-005`). Specification: `docs/TRAITS_TIERS_SPEC.md`.
- `TIER-017` `LowCallsUnknownClosure` — *Error*. "`@tier(low)` code cannot call the closure `f`: {reason}" — docs/LLVM_POC.md, "The tier of a closure" (decision D2). Suggestion: bind the closure in this function with `let f = fn(...) ...` (not `mut`), or call it from a `@tier(mid)` or `@tier(high)` function. Fires in `tier_check.rs` for a call whose callee is a local or a parameter, inside a `@tier(low)` function or method, unless the callee is an immutable `let` bound straight to a lambda in that function (a lambda written inside that function may call it too). A closure has the tier of the function it is created in and a function type carries no tier, so a parameter, a `mut` binding, a closure returned by a call (even from a LOW function) and anything else could belong to a higher tier, and LOW runs nothing that is not LOW. `@tier(mid)` and `@tier(high)` code may call any closure (handing one down to a MID function that calls it is the callback pattern), so the by-name rule of `TIER-005` is deliberately not applied to closures. The emitter in `crates/ubel_llvm` applies the same rule independently. Pinned by `tests/fixtures/*_closure_tier_*`.
- `TIER-018` `UnsafeFunctionOutsideUnsafe` — *Error*. "`labs` is an `extern fn` that is not declared `safe`, so it can only be used inside `unsafe { }`" — docs/FFI_DESIGN.md, decision D19. Suggestion: wrap the use in `unsafe { ... }`, or declare the function `safe extern fn` if it is sound to call with any arguments. Fires in `tier_check.rs` for any mention of an `extern fn` that is not `safe` (a call, a pipe stage, a bare name) when no `unsafe { }` block or statement encloses it; the span is the name. The flag is `DefKind::Function { needs_unsafe }`, set in name resolution from the `extern` marker attribute. The context is lexical: a closure written inside an unsafe block inherits it, a plain `{ }` block is not one, and it ends with its block. `unsafe { }` in expression position is its own AST node, `ExprKind::Unsafe`. Pinned by `tests/fixtures/*_extern_*` and `crates/rd_parser/tests/extern_unsafe.rs`.
- `TIER-019` `ExternCallOutsideLow` — *Error*. "`labs` is an `extern fn`, and an `extern fn` can only be used inside a `@tier(low)` function; this function is `@tier(high)`" — docs/FFI_LOW_ONLY.md, decision D31. Any mention counts, `safe extern fn` included. Suggestion: put the call in a small `@tier(low)` function and call that function from here. Pinned by `crates/rd_parser/tests/low_only.rs`.
- `TIER-020` `PtrOutsideLow` — *Error*. "a value of type `Ptr<u8>` can only exist inside a `@tier(low)` function; this function is `@tier(high)`" — docs/FFI_LOW_ONLY.md, decision D31. An expression of type `Ptr<T>`, or a `Ptr<T>` or `Ptr<T>?` parameter or result of a free function that is not LOW; reported once per function. Suggestion: move the code that makes or uses the pointer into a `@tier(low)` function and pass it what it needs (a list or a handle) as a parameter. Pinned by `crates/rd_parser/tests/low_only.rs`.

**BORROW-0xx**
- `BORROW-001` `ConflictingAccessWhileBorrowed` — *Error*. "cannot use `place` while it is mutably borrowed" — MEMORY_MODEL.md §9, `sema/borrow_check.rs` (Phase D). Fires when a `&mut` loan's `bound_place` (the local it's assigned to, e.g. `p` in `let p = &mut n`) is still *live* — will be read again later, per backward liveness over the CFG — at the point some other statement conflictingly reads or re-borrows the loan's place. Liveness-gated deliberately: a conflicting read after the loan's carrier has already had its last use is NOT flagged (see `ok_borrow_dead_after_last_use.ubl`) — that's the actual non-lexical-scope behavior this checker is built around, not a naive "any candidate is an error" rule. Secondary span points at the loan's own `&mut` site ("mutable borrow occurs here"). Suggestion: move the conflicting use before the borrow's last use, or restructure so the borrow doesn't need to outlive it. Scope, today: only mutable loans are checked (two shared loans never conflict with each other, and this checker doesn't yet distinguish "plain read" from "new borrow" among conflicting accesses precisely enough to safely check the shared-then-mutable-elsewhere direction — real, separate follow-up); only loans bound to a traceable local are checked (a borrow consumed inline, e.g. a bare call argument, has no carrier that could still be "live" later); intra-statement conflicts (two loans issued at the very same point, e.g. `f(&n, &mut n)`) are excluded upstream by `facts::collect` itself and never reach this check at all — a distinct, separate, not-yet-built piece of work.

**MOVE-0xx**
- `MOVE-001` `UseAfterMove` — *Error*. "use of `place` after it was already moved" — MEMORY_MODEL.md §9, `sema/move_check.rs`. Fires when a `Unique<T>`-typed local's bare (non-`&`/`&mut`) use is forward-reachable, over the same point-level CFG walk `BORROW-001` uses, from an *earlier* bare use of the same local, with no reinitialization (`facts::place_defined_at`) in between. May-analysis, same direction `BORROW-001` already takes: reachable on *some* path is enough, not every path. Reachability deliberately allows a move point to reach itself — the mechanism that catches a value consumed on every loop iteration without ever being reinitialized (see `err_move_in_loop_combined.ubl`); when that's what fired, `moved_span` and `used_span` point at the same line, correctly. Secondary span points at the earlier consuming use ("value moved here"). Suggestion: borrow instead of moving if the earlier use didn't need to consume the value, or reassign a fresh value before this point. Scope, today: only `let`-bound locals are tracked — a move-tracked local is identified *syntactically* (an explicit `Unique<...>` annotation, or an initializer that's directly a `Unique.new(...)` call), not via real type inference, so a `Unique<T>` value arriving more indirectly (returned from another function, round-tripped through a field) isn't tracked at all yet; a `Unique<T>`-typed function *parameter* isn't tracked either, only locals bound via `let`; a method-call receiver (`a.method()`) is conservatively treated as a move of `a`, matching the fact that `resolve_receiver` doesn't strip a `Unique` wrapper for dispatch yet either (`MEMORY_MODEL.md` §9's own open question) — each of these is real, separate, documented follow-up, not silently dropped. Since D32.2 (S2b) the same code also fires for a struct value in a free LOW function: a struct that is not marked `@copy` moves, its locals and by-value parameters are found from inferred types (`sema/move_struct.rs`, `move_check::check_program_typed`), a field read of a live one is not a move and a field read of a moved one is a use (docs/LOW_DESIGN.md).
- `MOVE-002` `CopyFieldNotCopy` - *Error*. "`@copy` struct `S` has field `f` that is not Copy: why" - docs/LOW_DESIGN.md (D32.2), `sema/copy_check.rs`. Fires once for each field of a struct marked `@copy` whose type is not Copy by Rust's rule (numbers, `bool`, `char`, shared references, `Ptr<T>`, other `@copy` structs, and tuples, arrays and optionals of those are Copy). A struct without `@copy` is not looked at.
- `MOVE-003` `NotOwned` - *Error*. "cannot move `place` out of a reference" (or "an element"), `sema/move_paths.rs` (S4a). A move-only value was taken by value through `&` or out of an index, which would leave two owners. Borrow it instead.

**LIFETIME-0xx**
- `LIFETIME-001` `UndeclaredLifetime`: *Error*. "undeclared lifetime `name`", from `sema/lifetime_check.rs`. Fires for a name used in a `where X outlives Y` clause, or written as `&name T`/`ref name T` anywhere inside a function's own param/return types or an `edge struct`'s own field types, that isn't one of the names that same declaration's `[lifetime ...]` list actually declares. Suggestion: add `lifetime name` to the declaration, or use a name it already declares.
- `LIFETIME-002` `DuplicateLifetimeParam`: *Error*. "lifetime `name` declared more than once". Secondary span points at the first declaration. Suggestion: remove one of the two entries, or rename one of them.
- `LIFETIME-003` `OutlivesCycle`: *Error*. "lifetime `name` cannot outlive itself" for the trivial one-element case (`L outlives L`); "outlives constraints form a cycle among `L`, `M`, ..." for a longer cycle found via a plain DFS over the declaration's own (always tiny) constraint graph. Suggestion: outlives relationships must form a strict ordering, with no lifetime directly or indirectly outliving itself.
- `LIFETIME-004` `BoundaryTooShort`: *Error*, from `sema/outlives_check.rs` (Phase E2 + E4, `docs/OUTLIVES_RULES.md`). "value doesn't live long enough for declared lifetime `L`". Fires at either boundary shape §3 names — a call to a function with a `[lifetime L]` param, or a struct literal for a struct with `[lifetime L]` (`edge` or not) — where the actual argument/field value at a `&L T` position resolves to a local bound to a loan (`let p = &x`), and none of that loan's own computed regions (Phase E1) reach the site's point — the loan was already killed (e.g. by a reassignment of the borrowed-from place) before it got here. Secondary span points at the loan itself. Suggestion: move the call/construction before the loan's last use, or restructure so the loan lives at least as long as this site.
- `LIFETIME-005` `OutlivesConstraintViolated`: *Error*, same pass, Phase E3. "`L` doesn't actually outlive `M` at this site". Fires when a boundary site declares two or more lifetimes with a `where L outlives M` constraint between them, both sides independently pass their own `LIFETIME-004`/`LIFETIME-006` check, but the *relative* ordering the signature promises doesn't hold — `M`'s resolved region (a fresh borrow's singleton point, or a live loan's own region) isn't a subset of `L`'s. One asymmetric special case: if `L`'s side resolves to one of the *caller's own* forwarded parameters, the constraint is accepted unconditionally regardless of what `M` resolves to (a forwarded parameter is valid for the caller's entire body, necessarily a superset of anything else traceable within it) — but the reverse (only `M` is a forwarded parameter) is conservatively rejected, since nothing computed within the body is provably a superset of "valid for the whole function." Secondary spans point at where each side is bound. Suggestion: pick arguments where the ordering actually holds, or drop the constraint if it isn't needed.
- `LIFETIME-006` `NonLocalBoundaryValue`: *Error*, same pass. "can't verify this value satisfies declared lifetime `L`". The conservative-reject case: the value resolves to a local, but that local is neither one of the caller's own parameters nor bound to any known loan (typically because it came from another call's return value — a call result is never itself registered as a loan). v1 can't prove it's fine, so it doesn't allow it, even in cases that are actually safe. Suggestion: bind it to a local first so its lifetime can be traced, or pass/store a fresh borrow directly.

---

## 5. Fold markers

Every fold region has an explicit, symmetric open AND close marker —
nothing is inferred from an implicit "this line's shape means the
region started here." A dumb line-scanner — a regex, an editor
extension, `grep` — can then carve up a rendered diagnostic at *any*
nesting depth by matching open/close pairs alone, no
indentation-sniffing, no real parser needed. This matters today
because every consumer (the pipeline dashboard, this very document's
worked example) is working from captured plain text, and it matters
later because it's the same shape an LSP client will eventually want
to fold in an editor:

- **`>>>` / `<<<`** — wraps the whole diagnostic. `>>>` opens the
  `error[CODE]: message` line itself; `<<<` is the diagnostic's last
  line, alone, closing it.
- **`~>` / `<~`** — wraps each individual *supplementary* block: a
  `note` (points at a secondary span) or a `help` (plain suggestion,
  no span). Every `~>` has exactly one matching `<~`, even a one-line
  `help` with no nested span block of its own — no "sometimes
  symmetric" exception to remember or special-case in a parser.

The one thing deliberately **not** wrapped in its own marker pair is
the primary span block (`-->`/`^^^^`, right after the `>>> error[...]`
line) — that's the one fact a fold-aware reader should never be able
to collapse away. Only the `~>`/`<~` blocks are meant to fold
independently of it and of each other.

No warning severity exists yet (every current error type is, well, an
error), so `warning[...]` is aspirational — but the marker scheme
already accounts for it: `>>> warning[...]` / `<<<` works identically,
nothing about `~>`/`<~` needs to change when warnings are added.

When real LSP support lands, `Diagnostic` (the struct `render()`
consumes) maps close to 1:1 onto LSP's own `Diagnostic` type — `code`,
`message`, `range` from `primary_span`, `relatedInformation` from
`secondary`. These text markers are the interim, file-based version of
the same split, not a dead end that gets thrown away once an LSP
exists.

---

## 6. Plain text by design — no ANSI, no color, ever, in `render()`

`render()` never emits an escape code. Two reasons, both load-bearing:

1. `diagnose.rs`'s output is always captured to a file
   (`results/<fixture>.txt`) and re-displayed inside an HTML `<pre>`
   block by `scripts/build_dashboard_report.py` — the same dashboard
   the pipeline results screenshot in this project's history came
   from. An embedded escape code shows up there as literal `\x1b[31m`
   garbage, not color.
2. One renderer, one behavior, everywhere it's called from beats a
   renderer with a color flag that's right in one caller and wrong in
   another. `error_manager.rs::report_all` — the legacy `crates/parser`
   CLI's error path, the one place a human might plausibly be looking
   at a real terminal — prints this exact same plain output for that
   reason, not because color wouldn't be nice there too.

If a genuinely interactive terminal consumer shows up later (a REPL),
it colorizes by wrapping `render()`'s plain output line-by-line, not by
teaching `render()` a second mode. Keep the one renderer honest.

---

## 7. Known limitation: multi-line spans

`Span` (`crates/core/src/lexer/token.rs`) tracks `start`/`end` as byte
offsets plus a single `line`/`column` pair for the **start** position
only — there is no `end_line`/`end_column`. For the overwhelming
majority of spans (an identifier, an operator, most expressions) this
is irrelevant since they don't cross a line boundary. For a span that
genuinely does — or, as happened in the worked example in §1, a span
that's simply wider than intended and runs past the end of its line —
`render_span_block` clamps the underline to however many characters
are actually left on that one source line, rather than either
panicking on an out-of-bounds slice or drawing a nonsensically long
underline that wraps visual garbage onto the next line.

You can see this clamping in the §1 example directly: `x`'s
`DuplicateDefinition` span runs a little past the end of `let x = 2`
(onto the trailing comment / towards the next statement), and the
underline visibly stops at the end of line 7 instead of continuing
past it. That's the clamp working as intended, not a rendering bug —
but it's also a sign the span itself is wider than it needs to be.
Tightening spans to their true minimal extent is a separate, lower-
priority cleanup from anything in this document; this section exists
so nobody re-discovers the clamping from scratch and "fixes" it into a
crash.

**If `Span` ever grows `end_line`/`end_column`:** `render_span_block`
is the one function that needs to learn to print multiple source lines
instead of clamping to one. Nothing else in `render.rs` assumes
single-line spans.

---

## 8. A bug this document's own worked examples caught

While building the renderer described in this document and actually
looking at real rendered output instead of trusting the underlying
data, a real, pre-existing bug turned up: `logos_lexer.rs` used
`#[logos(skip r"[ \t]+")]` to discard whitespace between tokens. A
`skip` match in `logos` is consumed with **no callback at all** — so
`update_position` (the function that advances `self.column`) never ran
for it. Every token's reported column silently undercounted by however
much whitespace had been skipped since the last real token, compounding
across a line. A token 8 spaces into an indented line was reported at
column 1, not column 9; a token in `    let mut outer` was reported at
column 7, not 13.

This meant that before this fix, **every column in every diagnostic the
compiler had ever produced was potentially wrong** — the "arrow points
at the exact wrong place" failure mode this whole document exists to
prevent, hiding underneath a rendering layer that would have drawn a
perfectly formatted, perfectly confident underline in the wrong spot.

Fixed by making whitespace an explicit, position-tracked token
(`#[regex(r"[ \t]+")] Whitespace`) discarded in `handle_logos_token`
right alongside `Newline`/`LineComment` — same discard behavior, but
`update_position` runs first. If you ever add another `#[logos(skip
...)]` directive to this lexer, ask whether it can *ever* match
something with nonzero width before adding it — if it can, it needs
this same treatment, not `skip`.

---

A second instance of the same lesson turned up independently, this
time in `type_table.rs`'s `SemaType::display()` — the function every
error variant in the registry above calls to render a type into its
`found` / `expected` / `on_type` / `escaped_type` fields. It explicitly
handled a dozen or so variants and fell through a `_ => "<type>".into()`
catch-all for everything else: `Dictionary`, `Queue`, `Stack`, `Set`,
`Tuple`, `Array`, `Slice`, every fixed-width numeric alias, `GcRef`,
`OwnedRef`, `Named` (**every user struct and enum**), and `Function`
(**every closure**). None of it errored or panicked — it silently
rendered the literal four-character string `<type>` in place of the
real type, in any diagnostic that happened to involve one of those.

Caught the same way as the lexer bug above: someone actually reading a
rendered diagnostic instead of trusting that the underlying data must
be right. `err_arena_escapes_closure_capture.ubl`'s
`ArenaRefEscapesBoundary` message read `&arena <type>` where it should
have read `&arena fn() int` — unhelpful, and indistinguishable at a
glance from a genuine "unknown type" versus a renderer gap. Every other
existing fixture up to that point only ever escaped, mismatched, or
called a missing method on a `List<T>`, so the gap had never been
exercised.

Fixed by writing out every `SemaType` variant explicitly — no catch-all
left in the match, so adding a new `SemaType` variant without also
handling its display is now a hard compile error, not a silent gap.
`Named` needed `SymbolTable` access to resolve a `DefId` back to its
declared name, so `display()`'s signature grew a `symbols: &SymbolTable`
parameter; both call sites (`type_infer.rs`'s `display_type` helper,
`tier_check.rs`'s `MidReturnContainsArenaRef` check) were updated to
pass it through. Composite and collection types render using this
language's actual surface syntax, pulled from `ast/types.rs`'s own doc
comments rather than guessed: tuples as `(int, string)`, arrays as
`[4]int`, slices as `[]int`, function types as `fn(int, int) bool`.

If you ever add a new `SemaType` variant, the compiler will now force
you to give it a `display()` arm in the same change — but double-check
the string you write actually matches this language's surface syntax
(`ast/types.rs`) rather than defaulting to a Rust-looking guess.

---

## 9. Physical folder reorganization

**Status: implemented.** What follows was originally written as a
proposal for review before anyone spent an afternoon executing it.
It's kept here as the record of what was decided and why — the
"before" state stays for context, and three corrections against the
original proposal are called out inline, same spirit as §8.

### What existed before this reorg

```
error_management/
├── error_manager.rs      (ErrorManager — accumulator, delegates to render.rs)
├── logger.rs             (Logger — plain leveled logging, unrelated to diagnostics)
├── render.rs             (THE renderer — Diagnostic, Diagnosable, render())
└── error_types/
    ├── lexical_error.rs  (LEX-0xx)
    ├── parse_error.rs    (PARSE-0xx)
    ├── name_error.rs     (NAME-0xx)
    └── type_error.rs     (TYPE-1xx ordinary + TYPE-2xx tier/arena, one enum)
```

This was already organized by *phase*, which is why the Error Code
Registry (§4) numbers by phase too. What it wasn't organized by is
*class within a phase* — "errors about dynamic naming" and "errors
about imports" were both just cases inside one flat `NameError` enum,
for instance. Per-class reference docs (see point 3 below) would need
that finer split to have a natural home; they still don't exist, so
the finer split hasn't been exercised yet either.

### The actual shape

```
error_management/
├── error_manager.rs      (same path; gained a tier_errors bucket)
├── logger.rs             (untouched)
├── render.rs             (untouched)
└── errors/
    ├── mod.rs             (aggregator: pub mod + re-exports, all five)
    ├── lexical/mod.rs      (enum LexicalError — unchanged variants/codes)
    ├── parse/mod.rs        (enum ParseError — unchanged variants/codes)
    ├── naming/mod.rs         <- renamed from name_error.rs
    │                          (enum NameError — unchanged variants/codes)
    ├── types/mod.rs         (TYPE-1xx variants only)
    └── tier/mod.rs           <- physically split out of TypeError
                              (TYPE-2xx variants, renumbered TIER-0xx)
```

Corrections against the original proposal, found during execution:

1. **Variant names were kept exactly as they were, not shortened.**
   The proposal suggested `TierError::RefEscapesBoundary` (dropping
   the redundant "Arena"). What actually shipped is
   `TierError::ArenaRefEscapesBoundary`, unchanged from its
   `TypeError` days — every other variant in `TierError` already
   names its condition without an "Arena" prefix problem
   (`MethodInWrongTier`, `IllegalTierCall`, ...), so shortening only
   this one variant for a redundant prefix its siblings don't share
   would have been inconsistent for no real gain. `tier/mod.rs`'s own
   module doc records this.
2. **The numeric tail was not "kept stable" the way the original
   wording implied.** `TYPE-201..207` became `TIER-001..007`
   (renumbered from 1), not `TYPE-201` → `TIER-201`. §4's "never
   renumber an existing code" rule is about not renumbering *after* a
   code is genuinely settled and grepped-for externally — nothing had
   shipped with a `TYPE-2xx` code outside this repo, so starting the
   new `TIER-0xx` family at 001 was the cleaner outcome, and it's
   what's actually in `tier/mod.rs` today.
3. **`diagnose.rs` and `pipeline.rs` silently dropped every tier
   diagnostic** until this was caught mid-session and fixed.
   `ErrorManager` correctly grew a `take_tier_errors()` bucket
   alongside `take_type_errors()`, and `tests.rs` correctly drained
   it — but both example binaries that walk error output only called
   `take_name_errors()` / `take_type_errors()`, so a real sema failure
   (correctly reported as `status: SEMA ERROR`) rendered *no*
   diagnostic text underneath it at all. Nothing failed to compile —
   `take_type_errors()` is a perfectly valid call on its own, so the
   type checker had no way to flag the missing `take_tier_errors()`
   call. Same shape as §8's bug: correct-looking, confidently-printed
   output hiding a real gap underneath. Fix was one line in each file;
   the lesson is now point 4 of "adding a new error class" below.

Per-class reference docs (`numbers.rs`, `undefined.rs`, etc. from the
original proposal) were **not** written as part of this pass — see
"Full reference" in §4 for the lighter stand-in that was built
instead, and the note below on why the full version stays deferred.

### Adding a new error class

The checklist in §4 ("Adding a new variant") is for extending an
*existing* class. Adding a whole new one — a `RuntimeError` for the
interpreter, say — is a different, slightly bigger list. Not needed
in practice yet, but worth writing down now that there's a real
second example (`TierError`) to generalize from:

1. New file: `errors/<name>/mod.rs`. Own enum, own `impl` with
   `span()`/`message()`/`suggestion()`, own `Display`, own
   `impl Diagnosable` with a fresh code prefix (pick the next unused
   short phase tag — `LEX`/`PARSE`/`NAME`/`TYPE`/`TIER` are taken).
2. `errors/mod.rs`: add `pub mod <name>;` and re-export the enum.
3. `ErrorManager` (`error_manager.rs`): add the `Vec<NewError>` field,
   `add_<name>_error`, `<name>_error_count`, `take_<name>_errors`, and
   wire it into `has_errors`, `total_errors`, and `report_all`'s
   section list — `TierError`'s addition is the template to copy.
4. **Grep every existing `take_<class>_errors()` call site**
   (`diagnose.rs`, `pipeline.rs`, `tests.rs`, and anywhere else that
   walks an error result) and add the new one. This is the step point
   3 above proves gets missed if it isn't a deliberate checklist item
   — nothing forces it at compile time.
5. §4: add the code table row and a "Full reference" entry in the
   same change.

Whether/when to build the deferred full per-class reference pages
(rustc `--explain`-style, one full worked example per code) is still
an open call — the folder-layout blocker that deferred them is gone
now, but writing ~33 of them is real, separate effort from anything
in this pass.
