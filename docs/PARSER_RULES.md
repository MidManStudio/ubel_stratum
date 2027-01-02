# Ubel Stratum — Parser Implementation Rules

> **Canonical reference for `crates/rd_parser`.  
> Every contributor reads this before touching a parse file.**

---

## 1. Architecture Decision

### What We Use: Recursive Descent + Pratt + Targeted Memoization

No table-driven parser. No code generation. No `build.rs`. Here is why each
candidate was considered and dismissed:

| Approach | Why Not |
|---|---|
| **LALRPOP (LALR)** | Compile-time code-gen too heavy for target hardware; already in `crates/parser` for reference only |
| **GLR** | Handles ambiguous grammars — our grammar is designed to be unambiguous; adds irreducible runtime overhead we do not need |
| **Full Packrat / PEG** | Memoises *every* rule at *every* position; blows memory on large source files; we only need memoisation at three specific ambiguity points |
| **Action/Goto Tables** | Table-driven LR parsing is fast but impossible to debug, produces terrible error messages, and requires external generation — all three are blockers for this project |

### What We Use Instead

```
┌─────────────────────────────────────────────────────────────┐
│  Top-level / Declarations / Statements / Types              │
│  → Recursive Descent (RD)                                   │
│                                                             │
│  Expressions (all operator forms)                           │
│  → Pratt / TDOP (Top-Down Operator Precedence)              │
│                                                             │
│  Specific ambiguities only                                  │
│  → Targeted cursor-restore memoisation (≤3 rules)           │
└─────────────────────────────────────────────────────────────┘
```

This is the same architecture used by Rust (rustc), Go, TypeScript, and
Python's CPython — not by accident.

---

## 2. Directory Layout

```
crates/rd_parser/
├── Cargo.toml
└── src/
    ├── lib.rs              ← public API: parse() / parse_expr_str()
    ├── prelude.rs          ← prelude declarations injected by parse()
    ├── cursor.rs           ← Cursor<'tok>: peek/advance/expect/sync
    ├── error.rs            ← error constructor helpers → core ParseError
    ├── parser.rs           ← Parser<'ast,'tok> struct + shared helpers
    └── parsers/
        ├── mod.rs          ← declares all sub-modules
        ├── parse_attr.rs   ← @tier, @cfg, @core, @tag, custom attrs
        ├── parse_type.rs   ← type expressions, lifetimes, generics
        ├── parse_pattern.rs← destructure patterns, match arms
        ├── parse_expr.rs   ← Pratt expression parser (hot path)
        ├── parse_stmt.rs   ← statements + blocks
        ├── parse_decl.rs   ← fn / struct / enum / trait / impl / extend
        └── parse_program.rs← package, imports, top-level item list
```

Each `parsers/parse_*.rs` file adds `impl Parser<'ast, 'tok> { ... }` methods.
This is valid Rust — `impl` blocks for the same type may appear in any module
within the same crate.

---

## 3. Performance Rules — No Exceptions

### 3.1 Inlining

```rust
// HOT PATH — Cursor primitives: called O(n_tokens) per file.
// MUST be #[inline(always)].
#[inline(always)] pub fn peek(&self) -> &TokenType { ... }
#[inline(always)] pub fn advance(&mut self) -> &'tok Token { ... }
#[inline(always)] pub fn eat(&mut self, tt: &TokenType) -> bool { ... }
#[inline(always)] pub fn is_at(&self, tt: &TokenType) -> bool { ... }
#[inline(always)] pub fn is_eof(&self) -> bool { ... }
#[inline(always)] pub fn current_span(&self) -> Span { ... }

// HOT PATH — Parser shared helpers used inside expression loops.
// MUST be #[inline(always)].
#[inline(always)] pub(crate) fn peek(&self) -> &TokenType { ... }
#[inline(always)] pub(crate) fn span(&self) -> Span { ... }
#[inline(always)] pub(crate) fn intern(&self, s: &str) -> &'ast str { ... }
#[inline(always)] pub(crate) fn emit(&mut self, err: ParseError) { ... }
#[inline(always)] pub(crate) fn enter(&mut self, ctx: ParseContext) -> ParseContext { ... }

// WARM PATH — parse methods called inside loops (e.g., param lists, match arms).
// Use #[inline].
#[inline] pub(crate) fn parse_type_expr(&mut self) -> Option<TypeKind<'ast>> { ... }
#[inline] pub(crate) fn parse_pattern(&mut self) -> Option<Pattern<'ast>> { ... }

// COLD PATH — error formatting, recovery, sync. NEVER inline.
// Annotate with #[cold] to move off the hot icache page.
#[cold] pub(crate) fn recover_to_decl(&mut self) { ... }
#[cold] pub(crate) fn recover_to_stmt(&mut self) { ... }
```

**Rule:** If a function can be called more than once per token, it is hot.
When in doubt, profile before adding `#[inline(always)]` to non-cursor code
(over-inlining hurts icache).

### 3.2 Token-Type Dispatch — Always `match`, Never HashMap

`TokenType` does **not** implement `Hash` or `Eq`. You cannot use it as a
HashMap key or a `phf_map!` key without adding those derives — which we have
not done and do not plan to.

Even if you add `Hash`, for an enum dispatch a `match` statement compiles to
a jump table in release mode and is faster than any hash lookup for small
sets.

```rust
// CORRECT — compiler generates a perfect jump table
fn infix_binding_power(tt: &TokenType) -> Option<(u8, u8)> {
    match tt {
        TokenType::Or             => Some((5,  6)),
        TokenType::And            => Some((7,  8)),
        TokenType::EqualEqual
        | TokenType::BangEqual    => Some((9,  9)),   // non-associative
        TokenType::PipeArrow      => Some((11, 12)),  // |> pipe
        TokenType::Pipe           => Some((13, 14)),
        TokenType::Caret          => Some((15, 16)),
        TokenType::Amp            => Some((17, 18)),
        TokenType::LeftShift
        | TokenType::RightShift   => Some((19, 20)),
        TokenType::Plus
        | TokenType::Minus        => Some((21, 22)),
        TokenType::Star
        | TokenType::Slash
        | TokenType::Percent      => Some((23, 24)),
        // Postfix: . () [] ? .?  — handled as their own arms in Pratt loop
        _                         => None,
    }
}

// WRONG — won't compile, and would be slower even if it did
static TABLE: phf::Map<TokenType, (u8, u8)> = phf_map! { ... };
```

### 3.3 `phf::phf_map!` — Only for String Keys

`phf` is correct for maps where keys are `&'static str` (known at compile
time). One approved use in the parser:

```rust
// Built-in attribute name → kind (in parse_attr.rs)
use phf::phf_map;

pub static BUILTIN_ATTRS: phf::Map<&'static str, BuiltinAttr> = phf_map! {
    "tier"   => BuiltinAttr::Tier,
    "cfg"    => BuiltinAttr::Cfg,
    "cfg_attr" => BuiltinAttr::CfgAttr,
    "core"   => BuiltinAttr::Core,   // ECS archetype component
    "tag"    => BuiltinAttr::Tag,    // ECS bitmask component
    "doc"    => BuiltinAttr::Doc,
    "system" => BuiltinAttr::System, // ECS system marker
    "inline" => BuiltinAttr::Inline,
    "cold"   => BuiltinAttr::Cold,
};
```

Do **not** put function pointers or closures in phf maps — the lookup overhead
is not worth it when `match` on `TokenType` is already a jump table.

### 3.4 HashMap / HashSet → `FxHashMap` / `FxHashSet`

Any runtime hash map in the parser that does not need DoS resistance (i.e.,
keys are not user-controlled strings at map-build time) uses `FxHashMap` from
the `rustc-hash` crate. This is a non-cryptographic hash, typically 2–3x
faster than `SipHash`.

```rust
use rustc_hash::{FxHashMap, FxHashSet};

// Memoisation cache (keyed by packed position+rule integer — no DoS concern)
let mut memo: FxHashMap<u64, MemoResult> = FxHashMap::default();
```

Never use `std::collections::HashMap` inside any parse function.

### 3.5 Pre-Allocate All Parse-Time Collections

Before starting any list parse (parameters, arguments, struct members, generic
params, import names, match arms, block statements), allocate with an estimated
capacity. Reallocating mid-list is waste.

```rust
// Estimated capacities — calibrate against real .strat files over time
pub(crate) const CAP_FN_PARAMS:     usize = 4;
pub(crate) const CAP_CALL_ARGS:     usize = 4;
pub(crate) const CAP_STRUCT_FIELDS: usize = 8;
pub(crate) const CAP_BLOCK_STMTS:   usize = 16;
pub(crate) const CAP_MATCH_ARMS:    usize = 8;
pub(crate) const CAP_GENERIC_PARAMS:usize = 2;
pub(crate) const CAP_IMPORT_LIST:   usize = 4;
pub(crate) const CAP_ATTR_ARGS:     usize = 2;

// Usage pattern — always bump-backed vec, never std::vec::Vec for intermediates
let mut params: bumpalo::collections::Vec<FunctionParam<'ast>> =
    self.arena.vec_with_capacity(CAP_FN_PARAMS);
// ... push into params ...
let params: &'ast [FunctionParam<'ast>] = params.into_bump_slice();
```

For types that are `Copy`, use `Vec::with_capacity` and then
`arena.alloc_slice_copy`:

```rust
let mut bounds: Vec<&'ast str> = Vec::with_capacity(CAP_GENERIC_PARAMS);
// ... push ...
let bounds = self.arena.alloc_slice_copy(&bounds);
```

### 3.6 Regex — Cache or Eliminate

The lexer (`logos`) handles all regex. The parser should **never** construct a
`Regex` inside a function call.

If a situation genuinely requires regex in parse time (e.g., re-parsing string
interpolation fragments):

```rust
use once_cell::sync::Lazy;
use regex::Regex;

// Declared once, compiled once.
static INTERP_EXPR_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\$\{([^}]*)\}").unwrap());
```

Direct alternatives to regex that are faster in parsing contexts:
- Char-by-char scanning with `cursor.advance()` — always preferred
- `memchr::memchr` for finding a single byte (e.g., end of a string segment)
- `memchr::memmem` for a byte subsequence

### 3.7 Lazy Statics

Use `once_cell::sync::Lazy<T>` (already transitively available) for any
heap-allocated static that cannot be `const`. Prefer `const` arrays/slices
for sync sets (they have zero overhead):

```rust
// GOOD — zero cost, lives in rodata
pub(crate) const DECL_SYNC: &[TokenType] = &[
    TokenType::Fn, TokenType::Struct, TokenType::Enum, TokenType::Eof, ...
];

// GOOD — heap-allocated static built once
static SOME_MAP: once_cell::sync::Lazy<FxHashMap<&'static str, u8>> =
    once_cell::sync::Lazy::new(|| { let mut m = FxHashMap::default(); ... m });

// BAD — re-allocated on every parse call
fn parse_something(&mut self) {
    let map: HashMap<_, _> = [("a", 1), ("b", 2)].into_iter().collect(); // NO
}
```

### 3.8 SIMD

SIMD opportunities in the **parser** (not the lexer, which logos handles):

| Use case | Tool | Where |
|---|---|---|
| Fast multi-token-type check (`is_any_of`) | Manual bitmask on discriminant | Pratt loop, sync sets |
| Finding end of byte sequence in source | `memchr::memchr` | String re-parsing |
| Batch identifier comparison | `std::simd` or manual u64 compare | Keyword disambiguation |

For `is_any_of` against a small static set, use a bitmask:

```rust
// Instead of: tt == A || tt == B || tt == C || tt == D
// Use: a const lookup against the enum discriminant

#[inline(always)]
fn is_assign_op(tt: &TokenType) -> bool {
    matches!(tt,
        TokenType::Equal
        | TokenType::PlusEqual  | TokenType::MinusEqual
        | TokenType::StarEqual  | TokenType::SlashEqual
        | TokenType::PercentEqual
        | TokenType::AmpEqual   | TokenType::PipeEqual
        | TokenType::CaretEqual
        | TokenType::LeftShiftEqual | TokenType::RightShiftEqual
    )
}
```

`matches!` on an enum expands to the same jump table as `match`. For sets
larger than 16, benchmark a `u64` bitset approach against a discriminant.

### 3.9 Arena — All AST Nodes

All nodes returned from parse functions are arena-allocated.

```rust
// CORRECT
fn parse_if_expr(&mut self) -> Option<&'ast Expr<'ast>> {
    let node = IfExpr { cond, then_branch, else_branch, span };
    Some(self.arena.alloc(node))  // lives as long as 'ast
}

// WRONG — leaks, breaks the ownership model
fn parse_if_expr(&mut self) -> Option<Box<Expr<'ast>>> { ... } // NO
```

Never `Box::new` inside a parse function. Never return owned `Vec<T>` from a
parse function; always intern to `&'ast [T]` before returning.

---

## 4. Expression Parsing — Pratt / TDOP

### 4.1 Concept

A Pratt parser assigns each operator a **binding power** (BP). The main loop
calls `parse_expr(min_bp)` recursively, consuming infix operators as long as
their left BP exceeds `min_bp`. This naturally handles precedence and
associativity without grammar explosion.

### 4.2 Binding Power Table for Ubel Stratum

All values are `u8`. Left-assoc: `left_bp = right_bp - 1`. Right-assoc:
`left_bp = right_bp`. Non-assoc (chaining forbidden): `left_bp == right_bp`
(caller must emit an error on a second consecutive comparison op).

```
┌──────────────────────────────────────────────────────────────┐
│ Operator group           │ Tokens              │ L   R       │
├──────────────────────────────────────────────────────────────┤
│ Assignment (right)       │ = += -= *= /= etc.  │  1   2      │
│ Range (left)             │ .. ..= ...          │  3   4      │
│ Logical Or               │ or  ||              │  5   6      │
│ Logical And              │ and &&              │  7   8      │
│ Equality (non-assoc)     │ == !=               │  9   9      │
│ Comparison (non-assoc)   │ < > <= >=           │ 11  11      │
│ Pipe operator            │ |>                  │ 13  14      │
│ Bitwise Or               │ |                   │ 15  16      │
│ Bitwise Xor              │ ^                   │ 17  18      │
│ Bitwise And              │ &                   │ 19  20      │
│ Shift                    │ << >>               │ 21  22      │
│ Additive                 │ + -                 │ 23  24      │
│ Multiplicative           │ * / %               │ 25  26      │
│ Unary prefix (right)     │ not ! - ~ await     │  —  27      │
│ Postfix / call           │ . () [] ? .?        │ 29   —      │
│ Generic open (speculative)│ <                  │ handled separately │
└──────────────────────────────────────────────────────────────┘
```

### 4.3 Pratt Loop Skeleton

```rust
// In parsers/parse_expr.rs

pub(crate) fn parse_expr(&mut self, min_bp: u8) -> Option<&'ast Expr<'ast>> {
    let lo = self.span();

    // ── Prefix ────────────────────────────────────────────────────
    let mut lhs = self.parse_prefix()?;

    // ── Infix loop ────────────────────────────────────────────────
    loop {
        let op_tok = self.cursor.peek_token().clone();  // cheap: Token is Clone

        let (l_bp, r_bp) = match infix_binding_power(&op_tok.kind) {
            Some(pair) => pair,
            None       => break,
        };

        if l_bp < min_bp { break; }

        self.cursor.advance();  // consume the operator

        // Postfix operators: no recursive call
        match op_tok.kind {
            TokenType::Dot       => { lhs = self.parse_field_access(lhs, op_tok.span)?; continue; }
            TokenType::LeftParen => { lhs = self.parse_call(lhs, op_tok.span)?; continue; }
            TokenType::LeftBracket => { lhs = self.parse_index(lhs, op_tok.span)?; continue; }
            TokenType::Question  => { lhs = self.parse_try_postfix(lhs, op_tok.span)?; continue; }
            TokenType::QuestionDot => { lhs = self.parse_null_safe_access(lhs, op_tok.span)?; continue; }
            _ => {}
        }

        // Infix: recurse for right-hand side
        let rhs = self.parse_expr(r_bp)?;
        let span = lo.merge(rhs_span);
        lhs = self.alloc(Expr { kind: ExprKind::BinOp { op: op_tok.kind, lhs, rhs }, span });
    }

    Some(lhs)
}

fn parse_prefix(&mut self) -> Option<&'ast Expr<'ast>> {
    let tok = self.cursor.peek_token().clone();
    match tok.kind {
        // Literals
        TokenType::IntLit(_) | TokenType::FloatLit(_) | ... => self.parse_literal(),

        // Identifiers — could be a variable, fn call start, or path
        TokenType::Ident(_) => self.parse_ident_or_path_expr(),

        // Grouping / tuple
        TokenType::LeftParen  => self.parse_paren_or_tuple(),

        // Blocks
        TokenType::LeftBrace  => self.parse_block_expr(),

        // Unary prefix
        TokenType::Minus | TokenType::Bang | TokenType::Not | TokenType::Tilde => {
            self.cursor.advance();
            let operand = self.parse_expr(27)?;
            Some(self.alloc(Expr { kind: ExprKind::UnaryOp { op: tok.kind, operand }, span: ... }))
        }

        // Await
        TokenType::Await => self.parse_await_expr(),

        // If expression
        TokenType::If => self.parse_if_expr(),

        // Match expression
        TokenType::Match => self.parse_match_expr(),

        // Try block
        TokenType::Try => self.parse_try_block(),

        // Unsafe block
        TokenType::Unsafe => self.parse_unsafe_block(),

        // Async block: `async { }` (not async fn — that's a declaration)
        TokenType::Async => self.parse_async_block(),

        _ => {
            self.expected(&["expression"]);
            None
        }
    }
}
```

---

## 5. Disambiguation Strategies

### 5.1 `<` — Less-Than vs Generic Open

This is the classic C++/Rust/Java ambiguity. Strategy: **optimistic speculative
parse with cursor restore**.

```
When Pratt encounters `<` as potential infix after an identifier/path:
  1. Save cursor position
  2. Try parse_generic_args()
     → scan for balanced < > (tracking nesting, skipping string literals)
  3. If balanced AND next token is ( { . :: → it's generic args; commit
  4. Otherwise → restore cursor, treat as less-than comparison (BP 11)
```

This is the one place targeted memoisation helps — cache the result of
`parse_generic_args` at a given cursor position so we don't re-scan if the
same generic expression appears in multiple positions:

```rust
// Key: cursor position (usize) — fits in u64, no hash collision risk
// Value: (Option<GenericArgs>, new_position)
type GenericMemo = FxHashMap<usize, (Option<GenericArgList<'ast>>, usize)>;
```

### 5.2 `from` — Single Meaning Now (Was: LINQ Query vs Import Statement)

`from` used to need position-based disambiguation: statement/top-level
position meant an import (`from mid.ecs summon`), expression position
used to mean a LINQ query start. LINQ is gone (§6), so `from` is back to
having exactly one meaning — it's only ever valid at statement/top-level
position, handled entirely by `parse_import_stmt` in `parse_stmt.rs`.
There's no expression-prefix arm for `TokenType::From` at all anymore;
`from` in expression position is simply a parse error (falls through to
`parse_prefix`'s `_ => { self.expected(&["expression"]); None }`
catch-all, same as any other token with no valid expression-starting
role).

```rust
// In parse_stmt.rs — statement-level, the only place `from` is legal
TokenType::From => self.parse_import_stmt(),     // `from X summon [Y]`
```

### 5.3 `(` — Tuple vs Grouped Expression vs Closure

Two-token lookahead resolves this without backtracking:

```
(                  → start speculative check
  next is )        → empty tuple ()
  next is Ident :  → struct-like field, or closure param with type — speculate
  next is |        → closure: | params | body  (but | is a different token anyway)
  next is expr     → grouped expression, parse normally; if , found → tuple
```

No memoisation needed; `(expr,)` vs `(expr)` is resolved when we see the `,`.

### 5.4 `|` — Pattern Alternative vs Bitwise OR vs Pipe

- In **pattern position** (match arm left side): `|` is an alternative separator
- In **expression position**: `|` is bitwise OR (BP 15)
- `|>` is the pipe operator (BP 13) — the lexer already produces a distinct
  `PipeArrow` token, so no disambiguation needed. The parser then lowers it to
  a call (section 5.13).

The parser knows which position it is in from context. Pattern parsing is
only called from `parse_match_arm` and `parse_let_pattern`, never from the
Pratt loop directly.

### 5.5 `then` — Single-Line if/elif/else Bodies (and an Alt Spelling for `=>`)

An `if`/`elif`/`else` branch body is either a full `{ block }` or the
single-line `then Expr` form:

```
IfBranchBody ::= "{" Stmt* "}" | "then" Expr
```

Unlike `Lambda` and match-arm bodies — both of which pick block-vs-expr
for free by checking whether `{` follows a hard delimiter (`)` for
`Lambda`, `=>` for match arms) — `if`'s condition has **no** hard
delimiter before its body: the condition is parsed by the general Pratt
expression parser, so `if a - 1 { ... }` would be genuinely ambiguous
(`- 1` reads as more condition) without an explicit marker. `then` is
that marker; it is not optional sugar the way the brace-free trick is
elsewhere.

`parse_if_branch_body` (in `parse_stmt.rs`) is the single shared
implementation, called from both `parse_if_stmt` (this file) and
`parse_if_expr` (`parse_expr.rs`) — same relationship
`parse_match_arm_body` already has to its two callers. It shares that
function's carve-out for `return`/`break`/`continue`/`fail` immediately
after `then` (those are statements, not expressions, in this language;
`if x < 0 then return null` parses as `IfBranchBody::Block` wrapping a
single statement, not as `IfBranchBody::Expr`).

Each branch of an `if`/`elif`/`else` chain is parsed independently — a
chain may freely mix `{ block }` and `then expr` branch-to-branch.

Separately, `then` is also accepted as an alternate spelling for `=>`
in match arms (`Some(x) then x`, identical to `Some(x) => x`). This is
purely stylistic — match arms already support brace-free single
expressions via `=>` alone — so it doesn't touch arm-body parsing at
all, only the separator token accepted in `parse_match_arm`.

---

### 5.6 `&`/`ref`, `&mut`/`ref mut`, `*`/`deref` — Dual-Spelled Reference Operators

Same precedent as `and`/`&&`, `or`/`||`, `not`/`!`: two distinct tokens,
unified at every site that matters into one AST node. Not two features —
`&x` and `ref x` produce the literally identical `ExprKind::Borrow`.

```
BorrowExpr ::= ("&" | "ref") "mut"? UnaryExpr
DerefExpr  ::= ("*" | "deref") UnaryExpr
```

Both live in `parse_prefix`'s prefix table at the same binding power as
`-`/`!`/`not`/`~` (28). `Amp` and `Star` keep their existing infix
meanings (bitwise-AND, multiply) — prefix and infix dispatch are
structurally disjoint positions in a Pratt parser, so adding a prefix
arm for a token that's already infix is the same zero-risk move as
unary `-` coexisting with binary `-`. No new ambiguity, no memoisation
needed.

The type-position grammar (`TypeKind::Reference`, `parse_type.rs`) got
the same treatment: `TokenType::Amp | TokenType::Ref` is now one match
arm sharing all the downstream construction code, so `&T`, `&mut T`,
`&L T` and `ref T`, `ref mut T`, `ref L T` all produce the identical
`TypeKind::Reference { mutable, lifetime, inner }` — this half already
existed before `ref` was added; only the alternate spelling is new.

**Real gotcha this surfaced, worth internalising for the next new
prefix operator:** adding a token to `parse_prefix`'s match is not
sufficient by itself. `Parser::can_start_expr` (`parser.rs`) is a
*separate* lookahead heuristic that statement-level constructs —
`return`, `fail`'s `or_else` fallback — use to decide whether a trailing
expression follows at all. It has its own token list, independent of
`parse_prefix`'s. Missing it here meant `return *x` silently parsed as
a bare `return` (void) followed by a dangling `*x` expression
statement — caught immediately by the first real fixture run, not by
inspection. Same failure shape, same lesson, as `where` colliding with
Linqerizer's `.query()`: check every place a new token needs to be
recognised, not just the obvious one.

---

### 5.7 `@attr(...) { item item item }` — Attribute Blocks

Not a new ambiguity to resolve — the `{` after a parsed attribute list
disambiguates cleanly with a single peek, no backtracking or
memoisation needed. Documented here anyway because it's the mirror
image of 5.6: another place where the language accepts a second,
higher-level spelling of something that already existed, this time to
avoid repeating the same attribute on every item in a group.

```
Item     ::= AttributeList Visibility? (FunctionDecl | StructDecl | ...)
           | AttributeList "{" Item* "}"
```

`parse_item_or_block` (`parse_decl.rs`) replaces the old `parse_item`.
Same attrs are parsed either way; if what follows is `{` instead of a
declaration keyword, every item inside gets the block's attrs/tier
applied by `apply_block_attrs` once each inner item has been parsed
normally (recursively — nested blocks fall out of that recursion for
free, no special-cased nesting logic anywhere).

**The merge rule is deliberately coarse-grained per attribute kind, not
per item:**
- `tier`: applied only if the item didn't write its own `@tier(...)` —
  checked by name specifically (`has_own_tier`), not "does this item
  have any attributes at all." A lone `@doc(...)` on one item inside a
  `@tier(low) { }` block must not silently opt it out of the tier — see
  `err_attr_block_unrelated_attr_keeps_tier.ubl`.
- The generic `attributes` list: always appended, regardless of tier
  overrides.

A function takes the block's tier in its `tier` field. A struct, an `impl`,
an `extend` and a trait pass it on to each of their methods that writes no
`@tier` (5.11). Every other item kind (`enum`/`trait`/`const`/`type`) only has
`attributes` to merge; tier is meaningless for them. `ImplBlock.tier` already had exactly this "one tier for a whole
group of methods" concept before this and is the precedent it generalises.

Collecting a block's items uses `Vec::split_off`, not in-place mutation
— `parse_item_or_block` doesn't know in advance how many items a
recursive call will produce (could be zero on a recovered error, one
for a plain item, or many for a nested block), so it takes everything
newly pushed, transforms it, and pushes it back rather than trying to
index into a still-growing `Vec` mid-loop.

---

### 5.7a `static` items: required type, recovery, own-tier checks

`static NAME: Type = expr` is a declaration keyword, so it needs no
disambiguation, but three rules in `parse_static_decl` and the
dispatcher are worth stating:

- **The type annotation is required.** A missing `:` is an ordinary
  `UnexpectedToken` (`PARSE-001`, context `StaticDecl`). Many functions
  assign to a static, so its type must not be decided by whichever body
  is inferred first.
- **Every failure recovers to the next item boundary.** After a missing
  `:` the cursor is still sitting on `= 5`; returning `None` without
  skipping lets the top-level loop parse `= 5` as an item and report a
  second, misleading error. Each early return in `parse_static_decl`
  calls `recover_to_decl()` after emitting (section 9). The test is
  `a_missing_type_annotation_is_one_diagnostic`.
- **Own-tier checks look at the item's own attributes, not the merged
  ones.** `apply_block_attrs` appends a block's attributes (including its
  `@tier`) to every inner item, so a check on the merged list would
  reject `@tier(low) { const N = 1 }`. The check runs in
  `parse_item_or_block` on the attributes parsed directly in front of
  the item: `@tier(...)` on a `const` is `PARSE-004`, and `@tier(mid)` /
  `@tier(low)` on a `static` is `PARSE-004` (`@tier(high)` is accepted).
  The diagnostic points at the attribute, found by name in `attrs`.

`TokenType::Static` is in all three sync sets (`DECL_SYNC`, the
top-level skip list in `parse_program.rs`, and the force-advance guard in
`parse_item_or_block`) so recovery stops at a `static` the same way it
stops at a `const`.

---

### 5.7b Imports: `as`, and what the parser does not check

An import entry is `Ident ("as" Ident)?`, in a `summon` and in a `from ... summon`, whether the
`from` form takes one name or a list. `ImportItem` keeps the name and its optional rename
together, so `[List as L, Dictionary]` is two entries, not three names. A missing name after `as`
is `PARSE-001` ("identifier after 'as'"). The entry is kept without its rename, because dropping
the error would import the name un-renamed and hide the mistake.

The parser accepts any path. Whether a path names something is name resolution's job
(`NAME-003`), and so is every rule about what a rename may be called (`NAME-002`).

`pub` in front of a `const` or a `type` is parsed and stored on the item
(`ConstDecl::visibility`, `TypeAlias::visibility`), as it is for a `static`. Nothing reads it
inside one file.

### 5.7c `async` and `await`

`async fn` and `await` are parsed in every tier: the parser holds no tier rule for either. An async
function or method records `is_async` and nothing else. `async { ... }` is not an expression of its
own: it parses to a `Lambda` with no parameters and `is_async_block` set, so every pass that handles
a closure handles the block, and only the passes that care about the difference read the flag (type
inference gives it the type `Task<T>`, the interpreter builds a cold task, and the native emitter
reports it unsupported).

The parser rejects nothing here. `async` is accepted on a method signature in a trait
(`MethodSig.is_async`), on a default method and on a method of a trait impl, as on any method;
`PARSE-004` was raised for the two trait cases until AS7. Whether an impl repeats the `async` of
its trait method (`TYPE-125`), whether an `await` sits inside an async function or block
(`TYPE-143`) and whether an async function declares a `Task<T>` (`TYPE-144`) are type
inference's rules.

### 5.7d `Task` before a `.`

`Task` is a reserved word, for the benefit of type syntax (`Task<T>`). In expression position it is
also the name of a static object, as `List` is in `List.new()`, so that `Task.spawn(t)` parses. The
parser takes `Task` as a name only when the next token is a `.`: `parse_prefix` routes it through
`parse_ident_expr` as it does the collection keywords, and `Parser::can_start_expr` answers the same
way, so that `return Task.spawn(t).join()` reads a value (`tests/call_and_return_parsing.rs`). A
`Task` anywhere else in an expression is still an error. What `Task.spawn` and `join` mean is type
inference's rule and the interpreter's; the parser reads an ordinary call.

### 5.7e `unsafe impl`

`unsafe` at item level can only start an impl. `parse_decl` routes `TokenType::Unsafe` to
`parse_unsafe_impl`, which consumes the keyword and requires `impl` next (anything else is an error
at that token, followed by `recover_to_decl`). It then parses the block with `parse_impl_block` and
sets `ImplBlock::is_unsafe`; the span of the block starts at `unsafe`. Attributes before it belong
to the impl as usual. Whether the trait may be unsafe is not the parser's question: `Send` and
`Sync` take an `unsafe impl`, and every other one is `TYPE-146` in sema. `unsafe { }` as a statement
or an expression is unchanged (`parse_unsafe_block`).

### 5.8 `{` after a bare identifier — Struct Literal vs Block

Found via exploratory testing (nested `while` loops doing a diagonal
grid scan), root-caused and fixed directly against the parser source,
not guessed at:

```
if x == y {
    hit_count = hit_count + 1
}
```

misparsed as `y { hit_count = hit_count + 1 }` — a struct literal named
`y` with one field `hit_count` — because `is_struct_open`'s 2-token
lookahead (`parse_expr.rs`) treats any `{ Ident Equal` opener as a
struct literal, and a block whose first statement happens to be a plain
assignment produces exactly that same 2-token shape. This is not a
lookahead-tuning problem: `{ Ident Equal` is genuinely ambiguous between
`Foo { field = value, ... }` and `Foo` followed by a block starting with
`field = value`; no fixed amount of extra lookahead resolves it in
general, since both parses are well-formed C-family-familiar syntax.

Same restriction Rust reaches for in the same spot. `Parser` carries a
`no_struct_lit: bool` (`parser.rs`), off by default. `enter_no_struct_lit`
turns it on for exactly one expression — the condition/iterable/scrutinee
immediately before an `if`/`elif`/`while`/`for`/`match` body, at both the
statement-position parsers (`parse_stmt.rs`) and the expression-position
ones (`parse_expr.rs`'s `parse_if_expr`/`parse_match_expr`) — and
`leave_no_struct_lit` restores whatever it was before. The struct-literal
postfix check in the Pratt loop (`parse_expr.rs`) just adds `&&
!p.no_struct_lit` to its existing conditions; nothing about
`is_struct_prefix`/`is_struct_open` themselves changed.

**The restriction has to be turned back off inside real brackets, not
just left on for the rest of the expression.** A first pass that set
`no_struct_lit` for the whole condition and only cleared it after
parsing broke the escape hatch — `if (Foo { x = 1 }).ready { ... }`,
parenthesizing a genuine struct literal being exactly how a person
opts back in when they do mean one there — because the flag is one
plain field on `Parser`, not scoped per nesting level, so it stayed on
for everything nested inside the condition, parens included. Caught by
actually running the fixture that exercises the escape hatch, not by
inspection: it failed to parse with an unclosed-`(` error. Fixed with a
second helper, `clear_no_struct_lit`, called at every point the parser
itself consumes an opening bracket with a mandatory matching close
before returning — `(...)` (both grouped and tuple), call arguments,
`[...]` index, and array-literal elements — since once inside a real
bracket pair a following `{` can only mean a struct literal; there is no
competing "this opens the block" reading left to be ambiguous with.
`parse_dict`/`parse_anon_object` (both themselves `{`-delimited, but
triggered as a *primary* expression rather than this postfix case) were
not touched — a dict or anon-object literal used directly as an
unparenthesized condition, itself containing a nested struct literal,
is unlikely enough to not chase down in the same pass; noted here rather
than silently left unconsidered.

**Tests:** `tests/fixtures/ok_condition_struct_lit_ambiguity_isolated.ubl`
(the four positions in isolation) and
`tests/fixtures/ok_condition_struct_lit_ambiguity_combined.ubl` (the
actual diagonal-grid scan that surfaced it, plus the parenthesized
escape hatch). No `err_` pair: the fix removes a miscompile, it doesn't
add a new intentional error path — attempting the ambiguous form now
either parses correctly (the common case) or, unparenthesized and
genuinely intended as a struct literal in a `bool`-typed condition,
still fails type-checking the same way it always would have once
parsed, same as any other type mismatch.

---

### 5.9 `>>` closing two generic argument lists, and lambda return types

`List<List<int>>` failed to parse because the lexer tokenizes `>>` as one
`RightShift` token: it cannot know it is inside a type. The fix is in the
cursor, not the lexer, since only the parser knows whether a `>` position
is a type position. `Cursor` gained `at_generic_close`, `eat_generic_close`
and `expect_generic_close`, plus one private field, `split_at`. A
`Greater` closes one list as before. A `RightShift` closes two: the first
call marks the token half consumed and leaves the cursor on it, the
second call advances past it. `restore` clears the mark, so a speculative
parse that abandons a half-consumed `>>` cannot leak state into its retry.
Every type-position closer (`try_parse_generic_args`, the single and
key/value collection forms, `Task<T>`, `parse_generic_params`, the
`pool<T>` allocator form) goes through it. Expression-position `>>` is a
real right shift and is never split, because nothing in expression parsing
calls the generic-close helpers.

Lambdas take no return type annotation, and `fn(x: int) string { ... }`
used to parse `string` as the entire expression body, leaving the block
dangling and surfacing as unrelated name errors. `parse_lambda` now does a
pure lookahead after the closing `)` (`lambda_return_type_ahead`): a type
name (an identifier or a collection keyword), optional dotted path and
generic arguments, optional `?`/`!`, then `{`. If that shape is found it
consumes the type tokens and emits one `PARSE-004` on the annotation, then
parses the block normally so nothing cascades. A bare `Ident {` is
ambiguous with a struct literal body (`fn(a: int) Point { x = a }`), so an
identifier-led type is only taken as an annotation when the token after
`{` is not `}` and is not `Ident =`.


### 5.10 `impl<T>` and `extend<T>`: parameters before the target

`impl` and `extend` take an optional generic parameter list directly after the
keyword, with the bounds a parameter can carry anywhere else:

```ubel
impl<T: Show> Show for Box<T> { ... }
impl<K: Hash, V> Size for Dictionary<K, V> { ... }
extend<T> List<T> { ... }
```

`parse_decl.rs` calls `parse_generic_params` right after consuming the keyword.
That needs no lookahead: the next token is `<` or the start of a trait path or
a target type, and neither starts with `<`. The list lands in
`ImplBlock.generic_params` and `ExtendDecl.generic_params` (an empty slice when
absent). The parser does not check that every parameter is used or that a
bound names a trait; that is the sema pass in `impl_patterns.rs`.

### 5.11 The tier of a method

A method's tier is decided at parse time, in this order:

1. its own `@tier(...)`;
2. otherwise the `@tier(...)` on the `impl`, `extend`, struct or trait around it;
3. otherwise the tier of a `@tier(...) { }` block around that item;
4. otherwise `HIGH`.

`has_own_tier` (`parse_attr.rs`) decides whether a list writes a tier, by the
attribute's name. It is never "the list is empty": an unrelated attribute such
as `@inline` or `@doc(...)` on a method does not change its tier (the rule 5.7
states for functions).

- `parse_impl_block` and `parse_extend_decl` give each method that writes no tier
  the block's own tier.
- `parse_struct_decl` passes the struct's own `@tier` to `parse_struct_member` as the
  default for its methods. `parse_trait_decl` does the same for `parse_trait_item`, which
  gives a required signature (`MethodSig.tier`) and a default method (`MethodDecl.tier`)
  the resolved tier. `MethodSig` carries `attributes` for this, so a tier block can tell a
  signature that writes a tier from one that does not.
- `apply_block_attrs` handles a block around the item. A struct, an `impl`, an
  `extend` or a trait that writes no tier of its own has the block's tier applied to
  each method that writes none (`retier_methods`, `retier_members`,
  `retier_trait_items`). An item that writes
  its own tier keeps it, and its methods already took it, so the innermost block
  wins when blocks nest.

No AST field carries a block's tier for an `extend`, a struct or a trait: it is resolved
onto `MethodDecl.tier` and `MethodSig.tier` here, and nothing downstream reads the
block's own tier. Sema reads those and checks every call to the method against
it (`TIER-005`, `docs/DIAGNOSTICS_RULES.md`).

The one tier the parser cannot decide is that of a method in `impl Trait for Type`
that writes none: it is the trait's, and the trait may be anywhere in the program or the
prelude. Sema resolves it when the impl is registered (`register_one_trait_impl`),
keeps the result in `SemaContext::method_tiers` keyed by the method's span, and every
pass that checks a method body reads the tier through `SemaContext::method_tier`.
A method counts as writing a tier when it, its `impl`, or a tier block around the impl
carries a `@tier` attribute (a tier block merges its own `@tier` into the attributes of
the item it wraps); a written tier that differs from the trait's is `TIER-016`.


### 5.12 `dyn Trait`, a contextual word at the start of a type

`parse_type_inner` reads `dyn Trait` and `dyn Trait<A, B>` into `TypeKind::Dyn { name, args }`.

- `dyn` is not a lexer keyword. It is an ordinary identifier that begins a type only when another
  identifier follows it, checked in the `Ident` arm before the primitive names. A lone `dyn`, or
  one followed by anything else, is the name `dyn` as before, so `let dyn = 5` and
  `fn keep(dyn: int)` still parse. No fixture used `dyn` as a name when this was added.
- The trait is one identifier with optional generic arguments (`try_parse_generic_args`).
  `dyn A + B` is not parsed; the `+` is left to the caller and reported there.
- `try_eat_lifetime_label` reads `&name Type` as a reference with a lifetime label, and `dyn`
  followed by an identifier has that shape, so `&dyn Shape` would have become the label `dyn` and
  the type `Shape`. The function returns `None` for `dyn` followed by an identifier. A lifetime
  cannot be named `dyn`.
- The exhaustive matches over `TypeKind` that needed a `Dyn` arm are in `lifetime_check.rs` (the
  arguments are walked, so an undeclared lifetime inside them is `LIFETIME-001`) and in sema type
  lowering (`ast_type_to_sema`); the `extend` target check reports it as unsupported. The
  interpreter's cast function already passes a value through for an unknown target, so
  `x as dyn Trait` needs nothing there.

### 5.13 `|>`, lowered to a call while parsing

`lower_pipe` in `parse_expr.rs` rewrites `left |> stage` into the call it stands for, so no later
pass has a pipe case to get wrong:

```
x |> f         =>  f(x)
x |> f(a, b)   =>  f(x, a, b)      the piped value is the first argument
x |> f?        =>  (f(x))?
x |> f(a)?     =>  (f(x, a))?
```

- The stage is what `parse_bp` returns at the right binding power (14). A `Call` stage gets the
  piped value inserted as its first argument, ahead of any named argument. A `Try` stage is
  lowered underneath and wrapped again, so `?` applies to the result of the call. Anything else (a
  name, a path, a field, a lambda) becomes the callee of a one-argument call.
- The head of the stage is read as a callee. A dotted name is a `Path` unless it is called:
  `a.plus(5)` reads `plus` as a field access on `a` (a method, an enum variant, a static function),
  which is the shape sema resolves as a call target, and only that shape reaches the method-call
  dispatch with its tier rule, trait dispatch and `TYPE-104`. The stage `a.plus` is that callee
  without its parentheses, so `parse_ident_expr` reads its last segment the same way when
  `Parser::pipe_stage` is set, and `x |> a.plus` lowers to exactly `a.plus(x)`. Without that the stage
  stayed a `Path`, and `5 |> a.plus` passed from a `LOW` function to a `HIGH` method that
  `a.plus(5)` rejects with `TIER-005`. `pipe_stage` is set around the stage and taken by the first
  primary expression of it (`parse_prefix`), so a dotted name inside an argument (`x |> f(a.n)`) stays
  a `Path`. The span of such a head ends with its own segment, not at the next token.
- Parentheses leave no node, so `x |> (f(a))` lowers exactly like `x |> f(a)`. A stage that
  evaluates to a function to be applied to the piped value is bound to a name first.
- Chains are left-associative: `a |> f |> g` is `g(f(a))`, built one call per turn of the Pratt loop.
  Arithmetic binds tighter than `|>` (`1 + 2 |> double` is `double(1 + 2)`) and comparison looser
  (`5 |> double == 10` is `(5 |> double) == 10`).
- Spans: the call spans from the start of the whole pipe expression to the end of the stage, and a
  `Try` wrapper spans to the `?`. Sema keys the type of an expression by its span, so two nodes
  must never share one. The call ends before the `?`, and it starts at the piped value, where the
  stage's own node starts later.
- Before the lowering sema typed the right side as an expression of its own. The result of
  `5 |> double` was the function type `fn(int) int` and a stage `add(1)` was checked as a call with
  one argument too few (`TYPE-102`). The interpreter evaluated the stage as an expression of its own
  and called the resulting function with the piped value.
- The rewrite is syntactic, so it does not break the rule that the parser holds no semantics.
- `ExprKind::Pipe` is no longer produced by `rd_parser`. The variant stays for the reference
  LALRPOP parser (`crates/parser`) and the visitors, and the sema and interpreter arms for it are
  not reached from this parser.
- Tests: `tests/pipe.rs`. Fixtures: `ok_pipe_isolated`, `ok_pipe_combined`, `err_pipe_arity_isolated`,
  `err_pipe_type_isolated`, `err_pipe_value_type_isolated`.
- Two spans are kept apart on purpose and no test can tell: the lowered call does not take the span of
  the stage's own node, and the `Try` wrapper does not take the span of the call under it. Several
  sema tables are keyed by span (`expr_types`, `int_literal_types`, `trait_call_sites`), so the
  separation avoids a latent collision, but a mutation that merges them is not observable through
  any program that exists today.

### 5.14 Nesting limit: `PARSE-006`

Every pass after the parser walks the tree recursively. Type inference needs about 15 KB of stack
per level in a debug build (about 1 KB in a release build), name resolution about a tenth of that,
and the interpreter more than type inference. A left-leaning chain such as `a + a + a + ...` is a
tree as deep as it is long, although the Pratt loop builds it without recursion, so a long chain
overflowed the stack and aborted the process: at about 68 operators on a 1 MB stack and about 526
on 8 MB. In a browser the overflow runs off the start of linear memory and shows as
"index out of bounds".

- `MAX_NESTING` (`parser.rs`, 1000) bounds the depth. `Parser::nest` counts the open levels:
  `parse_bp` and `parse_block_inner` each enter one, and the Pratt loop adds one per node it wraps
  around the left operand (`wraps`), checked against the limit on every turn. So a chain of N
  operators, N nested parentheses, N nested calls and N nested blocks all count N.
- Every `enter_nesting` is paired with a `leave_nesting`, whatever it returned. Past the limit
  `report_too_deep` emits `PARSE-006` once and returns `None`.
- The error is fatal, as rustc's recursion limit is. The unclosed delimiters of the over-deep
  construct make every later token unreliable, so once it is reported `emit` drops every later parse
  error. Without that a nested block produced a stray `PARSE-001` for each `}` the failed construct
  never opened. Errors found before the limit are kept. The parser keeps reading the rest of the
  file (it returns `None` up the stack and recovers as usual) and reports nothing more.
- The limit alone is not enough, since the passes need stack for 1000 levels. The entry points run
  on a thread with a 256 MB stack (`ubel_stratum::stack::with_big_stack`: the CLI `main`, and
  `check_source`, which the language server and the tests use). The stack is reserved, not used.
  A browser build has no threads, so `crates/wasm_playground/build.rs` sets a 16 MiB stack at link
  time; measured in a release build the cost is about 1.1 KB per level for an operator chain and
  about 1.6 KB for nested calls, which is about 2 MB at the limit.
- A new recursive parse function that can nest without bound enters `enter_nesting`. A function
  that loops without recursing and wraps a node each turn counts its turns the way the Pratt loop
  does.
- Tests: `tests/nesting_limit.rs` and the unit tests in `core/src/stack.rs`. Fixtures:
  `ok_nesting_long_chain_isolated`, `err_nesting_too_deep_isolated`.

### 5.15 Two contracts that went wrong

- **`parse_call` never consumes `(`.** Both callers consume it first and pass its span: the Pratt loop
  (`f(...)`) and `parse_dot` (`a.f(...)`). `parse_call` used to consume a `(` itself when it saw one.
  `parse_dot` leaves its `(` unconsumed, so that suited it, but the Pratt loop had already consumed
  its own: a first argument that starts with `(` (`f((a + b))`, `f((1, 2))`, `v.push((x))`) lost its
  own parenthesis to the call and left the call's closing `)` dangling (`PARSE-001`). Tests:
  `tests/call_and_return_parsing.rs`.
- **`can_start_expr` mirrors `parse_prefix`.** `return`, `break` and `or return` read a value only when
  the next token, on the keyword's own line, can start an expression (`Parser::value_follows`: a new line ends the
  statement). The list left out `DoubleLit`, `TypedIntLit` and the
  built-in collection names (`List`, `Dictionary`, `Set`, `Queue`, `Stack`, `InlineList`), so
  `return 3.0 * r`, `return 5u32` and `return List.new()` parsed as a bare `return` followed by a
  dead statement, and the function returned `void` (`TYPE-101`, expected `double`, found `void`). The
  table in `tests/call_and_return_parsing.rs` has one row per kind of expression start, so a prefix
  arm added without a row shows up in review. Fixtures: `ok_call_parens_isolated`,
  `ok_return_literals_isolated`.

## 6. LINQ Query Parsing — Removed

There used to be a dedicated LINQ sub-parser here (`from x in expr where
... select ...`, called from the Pratt prefix arm same as `parse_if_expr`
still is). It's gone — removed outright, not deprecated — as of the
session that decided `Linqerizer<T>` (see `docs/DATASTRUCTURES.md`) would
be the actual query mechanism going forward.

**Why removal, not "keep both":** the old implementation was fully wired
end-to-end — real parser, name resolution, type inference, tier
enforcement (`TierError::LinqInWrongTier`, `TIER-007`, now retired per
`docs/DIAGNOSTICS_RULES.md` §4's "never reassign a retired code" rule),
and a real interpreter routine (`eval_linq`). But it was eager (not
lazy), hardcoded to `Value::List` only (`Dictionary`/`Queue`/`Stack`/
`Pool` sources would have panicked), `group_by` was a literal `// TODO`
no-op, and — the deciding factor — it had **zero fixture coverage**. It
had never actually been run. Keeping it running alongside `Linqerizer<T>`
would mean two different implementations of "iterate, filter, project"
that could silently drift apart from each other over time, which this
codebase has explicitly avoided elsewhere (see `list_methods.rs`'s own
header comment on why `len`/`push`/`pop`/`contains` were consolidated
into one real implementation instead of two hand-written copies).
`Linqerizer<T>` covers everything the old grammar did and more, as an
ordinary value/type with chainable methods rather than special
expression-level grammar — no dedicated sub-parser, no contextual-keyword
handling, no grammar-level ambiguity with plain method calls.

**What's still true of the surrounding grammar:** `from` remains a real
token — it's still how `@IMPORTS`-equivalent `from X summon Y` import
statements start (§5.2's disambiguation notes there are unaffected,
since that was always position-based: `from` at statement/top-level was
never the LINQ path to begin with). `where` remains a real reserved
token too, used for match-arm guards (`pattern where expr => ...`,
§8's `parse_match_arm`) — LINQ's `where` clause reused that same token,
so removing LINQ cost it nothing. `order_by`/`group_by`/`select` were
never real lexer keywords in the first place — always plain `Ident`
tokens the old LINQ sub-parser lexeme-matched — so they needed no
cleanup beyond deleting the `LINQ_KEYWORDS` phf map and
`is_linq_keyword` helper that did that matching (`rd_parser/src/
keywords.rs`).

---

## 7. Targeted Memoisation

Only three rules are memoised. No full packrat.

```rust
/// The three rules worth caching.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoRule {
    GenericArgs    = 0,   // < T, U > after ident
    TypeExpr       = 1,   // full type expression (used in param lists)
    ClosureParams  = 2,   // | a: T, b: T | before ->
}

/// Key: (start_position << 2) | rule_discriminant
/// All three rules fit in a u64 key with no collision for any realistic file.
pub(crate) struct MemoCache<'ast> {
    map: FxHashMap<u64, MemoEntry<'ast>>,
}

pub(crate) enum MemoEntry<'ast> {
    // Parse succeeded, result ends at this cursor position
    Hit { result_end_pos: usize, node: MemoNode<'ast> },
    // Parse failed at start_position for this rule — don't retry
    Miss,
}
```

The memo cache lives on the `Parser` struct and is allocated once at parse
start. Clear it when entering a new top-level item if memory pressure is a
concern; in practice it is small.

---

## 8. @Attribute Parsing Rules

All `@` attributes are parsed before the declaration they annotate. The
attribute parser (`parse_attr.rs`) runs first and returns a
`Vec<Attribute<'ast>>` which the declaration parsers consume.

```
AttributeList ::= Attribute*
Attribute      ::= "@" Ident AttrArgs?
AttrArgs       ::= "(" (AttrArg ("," AttrArg)* ","?)? ")"
AttrArg        ::= Ident                            (* @derive(Eq) *)
               | Literal
               | Ident "=" Literal                  (* @x(name = "a") *)
               | Ident AttrArgs                     (* nested *)
```

`@cfg` and `@cfg_attr` do not use this argument grammar; they have their own,
below.

An attribute list can apply to one following item, or to a whole
`{ }`-delimited group of them — see §5.7 for the block form and its
merge rules.

### Built-in Attribute Dispatch

Use `BUILTIN_ATTRS: phf::Map<&str, BuiltinAttr>` to identify compiler-known
attributes. If name is not in the map → custom/user attribute, stored as-is
for downstream tools (ECS codegen, IDE plugins, etc.).

### `@cfg` and `@cfg_attr`

The full grammar is in `ubel.ebnf`; the design record is `CFG_DESIGN.md`.
**Syntax only:** nothing evaluates a predicate yet, so every item is compiled.

```ubel
@cfg(editor.enabled)                               // bare key
@cfg(target.os = "linux")                          // dotted key, compared
@cfg(target.os.version >= "13.2")                  // = < <= > >=
@cfg(all(build.test, not(any(true, false))))       // any nesting depth up to PARSE-006
@cfg_attr(build.debug_assertions, inline)          // attributes written without @
```

`@cfg` takes exactly one predicate. A value is a string or an integer. `not` is
a keyword of the language, so the predicate parser reads that token itself;
`eat_ident` does not accept it.

In the AST a bare key is `AttrArg::Ident`, a comparison is `AttrArg::Named`
with an `AttrOp`, `true` and `false` are `AttrArg::Bool`, and `not`, `any` and
`all` are `AttrArg::Nested`. A dotted key is one interned string.
`@cfg_attr` holds its predicate first, then each added attribute as `Ident` or
`Nested`. Nothing expands it: a `tier` or `derive` added this way has no effect
yet.

**Positions.** Any declaration or block of declarations, methods, trait items,
`impl` and `extend` blocks, imports, struct fields and properties, enum
variants and the fields of a variant. Imports, fields and variants take `@cfg`
and `@cfg_attr` only, and so does the head of a `{ }` group inside a body
(`parse_body_entry`). A group gives its attributes to every entry in it. An
import group holds only imports, because imports come first in a file
(`starts_import` looks ahead past the attributes to decide).

**Recovery.** A rejected argument list is skipped up to its own `)`, so the item
after the attribute is still parsed. With the `)` missing, the skip stops at the
first token that cannot be an argument (`ends_attr_args`). Each failure path
emits a diagnostic first: a silent `?` on this path once dropped `@cfg(not(..))`
and any `const`, `static` or `type` behind a bad predicate.

### ECS Attributes

`@core` and `@tag` on `struct` declarations map to `BuiltinAttr::Core` and
`BuiltinAttr::Tag`. The parser stores them as regular `Attribute` nodes — it
does **not** validate that `@core struct` has no fields marked private or that
`@tag struct` is zero-sized. That is the ECS codegen pass's job.

---

## 9. Error Recovery

Recovery uses panic-mode synchronisation. When a hard error occurs:

1. Emit the error via `self.emit(...)` — **always emit before recovering**
2. Call the appropriate sync function
3. Return `None` from the current parse method

```rust
// Declaration-level sync — find the next item boundary
pub(crate) fn recover_to_decl(&mut self) {
    self.cursor.skip_until_any(Self::DECL_SYNC);
}

// Statement-level sync — find the next ; or }
pub(crate) fn recover_to_stmt(&mut self) {
    self.cursor.skip_until_any(Self::STMT_SYNC);
    self.cursor.eat(&TokenType::Semicolon); // consume the sync token
}
```

Rules:
- **Never silently skip tokens** without emitting a diagnostic first
- **Never panic** in a parse function — return `None`, let the caller decide
  whether to recover or propagate
- After recovery the parser must be in a state where it can continue to produce
  useful diagnostics for the rest of the file — do not stop at first error

---

## 10. Visitor Pattern — Sema Only

The question of "do we need a visitor?" — yes, but not in the parser.

The parser produces the AST and stops. It does **not** walk the AST for
type checking, tier enforcement, or name resolution. Those are semantic passes.

```
Parser  →  AST
               ↓  NameResolutionVisitor   (sema/name_resolution.rs)
               ↓  TypeInferenceVisitor    (sema/type_infer.rs)
               ↓  TierCheckVisitor        (sema/tier_check.rs)
```

A `Visitor` trait on the AST enables each sema pass to be independent:

```rust
// Proposed — goes in crates/core/src/ast/visitor.rs (future)
pub trait AstVisitor<'ast> {
    fn visit_program(&mut self, p: &'ast Program<'ast>)          { walk_program(self, p) }
    fn visit_function_decl(&mut self, f: &'ast FunctionDecl<'ast>) { walk_fn(self, f) }
    fn visit_expr(&mut self, e: &'ast Expr<'ast>)               { walk_expr(self, e) }
    fn visit_stmt(&mut self, s: &'ast Stmt<'ast>)               { walk_stmt(self, s) }
    // ... one method per node type, default impl calls the walker
}
```

The parser does not implement or call any visitor. Adding one to the parser
would couple parsing and semantics, which we specifically avoid.

---

## 11. What Belongs Where

| Question | Answer |
|---|---|
| Is this `await` inside an async function or block? | **TypeInfer** (`TYPE-143`); the parser accepts `await` anywhere |
| Does an async function declare a `Task<T>`? | **TypeInfer** (`TYPE-144`) |
| Is this a valid type expression? | **Parser**: syntactic validity only; **TypeInfer**: structural validity |
| Is this attribute recognised? | **Parser**: known vs unknown via phf; **ECS codegen**: ECS-specific validation |
| Are these lifetime constraints satisfiable? | **TierChecker / Borrow pass**: not the parser |
| Is this `edge struct` used in the right tier? | **TierChecker**: not the parser |
| Does this `summon` path name anything? | **Module linker** for a path outside `std` (`rd_parser/src/modules`), **name resolution** for one file; `NAME-003` either way. The parser accepts any path |
| Do these constants and statics depend on each other in a loop? | **Name resolution** (`NAME-009`), not the parser and not the interpreter |
| Does a `using` binding have a cleanup? | **Interpreter**: the `dispose` of the `Dispose` impl of the value runs at the end of the block. The parser reads `using` as one statement, and no pass checks the type of a binding |

The parser's job: turn a flat token stream into a tree. No more.

---

## 12. Pre-Submit Checklist

Before merging any change to `crates/rd_parser`:

- [ ] All `Cursor` primitives have `#[inline(always)]`
- [ ] All hot inner loop helpers in `parser.rs` have `#[inline(always)]`
- [ ] No `std::collections::HashMap` anywhere — only `FxHashMap`
- [ ] No `Box::new()` in any parse return path — only `self.arena.alloc(...)`
- [ ] All list-building code starts with `Vec::with_capacity(CAP_*)` or `arena.vec_with_capacity(...)`
- [ ] No regex constructed inside a function — `once_cell::sync::Lazy` only
- [ ] Any new static string dispatch map uses `phf_map!`
- [ ] Error-path functions annotated `#[cold]`
- [ ] Recovery always emits a diagnostic before skipping
- [ ] Memoisation only for the three approved rules (GenericArgs, TypeExpr, ClosureParams)
- [ ] No sema logic in any parse function
- [ ] New token types: update `infix_binding_power` / `prefix` match in `parse_expr.rs`
- [ ] New prefix-position token: also update `Parser::can_start_expr` (`parser.rs`) — it's a separate lookahead list from `parse_prefix`'s, and `return`/`fail`'s fallback both depend on it (see §5.6's gotcha); the table in `tests/call_and_return_parsing.rs` has one row per start token, and a token missing from the list makes `return <expr>` a bare `return`
