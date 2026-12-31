# Conditional Compilation and Attributes: Design Notes

Status: **in progress; discussion record, not an implementation specification**.

This document records decisions made while planning Ubel Stratum cfg behavior,
the research that informed them, and open questions. `@cfg` syntax is parsed
everywhere, and the narrow `build.test` predicate slice described below is now
evaluated before module loading and semantic analysis. All other predicates
remain unevaluated until the full `cfg` workstream lands.

## Goals

- Let one Ubel program select declarations for target, build, and package
  feature/custom-cfg context.
- Keep cfg evaluation deterministic and consistent across compiler frontends.
- Use a readable hierarchical target namespace informed by Rust and Zig.
- Keep compile-target CPU capabilities distinct from runtime hardware detection.
- Support Mid Engine and its future library without hardcoding engine-specific
  predicates into the language.

## Status in the current repository

- The parser accepts the whole `@cfg` and `@cfg_attr` syntax below, in every
  position listed under "Predicate model and filtering", the `package` line
  included, and reports each malformed form.
- The AST stores the attributes on declarations, members, fields, variants and
  imports.
- Unknown attributes are preserved as metadata for downstream tools.
- There is no cfg evaluator, declaration-filtering pass, cfg CLI context, or
  package-level cfg implementation yet. **Every annotated item is compiled**, so
  two definitions of one name under opposite predicates are still a duplicate
  (NAME-002), and `@cfg_attr` adds nothing.
- `@cfg` on the `package` line is stored with the rest; it gates nothing yet.

See `PARSER_RULES.md` section 8, `ubel.ebnf`, `MODULE_DESIGN.md` sections 2.7
and 7, and `crates/rd_parser/src/parsers/parse_attr.rs`.

## Syntax

The grammar is in `ubel.ebnf` under "Conditional compilation". These points were
chosen while implementing the parser and have not been confirmed as design
decisions:

- A comparison value is a string or an integer. A bare word (`os = linux`) and a
  boolean (`x = true`) are rejected: a boolean key is written bare.
- `==` and `!=` are rejected with a suggestion (`=`, `not(..)`).
- A trailing comma is accepted in every predicate list.
- Imports, fields, variants and `{ }` groups inside a body take `@cfg` and
  `@cfg_attr` only.
- Statements, parameters and match arms take no cfg.
- `@target_feature(cpu = [..])` and dotted attribute names are not part of this
  syntax and still do not parse.

## Decisions recorded so far

### Predicate model and filtering

- Use `@cfg(...)` attributes and cfg blocks, with Rust-like Boolean
  composition: `not(...)`, `any(...)`, and `all(...)`.
- A false predicate removes the annotated form before name resolution,
  type-checking, and later compiler stages. Parsing still checks the syntax of
  cfg-disabled source; malformed disabled syntax is an error.
- Multiple cfg attributes, enclosing cfg blocks, and an item's own cfg
  conditions accumulate with logical AND.
- Cfg is for declaration/member selection, not conditional runtime execution.
  The Rust-like `cfg!(...)` Boolean expression is out of scope initially.
- Cfg may be used on imports. A cfg-disabled import should be filtered before
  its module is loaded.
- Supported positions include declarations, methods and trait members,
  impl/extend blocks, struct fields, enum variants, and imports. Grouped cfg
  blocks should be supported at the positions where the grammar can sensibly
  group members.
- Cfg on a `package` line to gate a whole file is deferred to the module-system
  phase.
- The earlier proposed generic keys `target`, `platform`, and `build` are
  superseded by the hierarchical model below; they are not settled aliases.

### Boolean and attribute composition

- `not` takes exactly one predicate.
- `any` and `all` accept zero or more predicates, matching Rust:
  `all()` is true and `any()` is false.
- **Decision:** support the literal predicates `true` and `false`, matching
  Rust and allowing generated/composed conditions to express constants.
- `@cfg_attr(predicate, attr1, attr2, ...)` is in scope. It follows Rust-like
  behavior: when the predicate passes, listed attributes are added as though
  written directly. The generated attribute spellings omit `@`.
- `cfg_attr` expansion is recursive and may generate `cfg` or another
  `cfg_attr`; it may also generate any otherwise-valid Ubel attribute.
- `cfg_attr` syntax details and diagnostics still need a parser design.

### Build context and frontend behavior

- Target/platform/build context is shared across a build.
- Features and custom cfg values are package-scoped. Until package manifests
  exist, CLI feature/custom-cfg settings apply to the root package; dependency
  package selection is deferred to package design.
- Features are opt-in. Feature activation uses `--feature NAME` or
  `--features a,b`, not generic `--cfg feature=...`.
- **Decision:** accept both `feature = "editor"` and the dotted boolean
  shorthand `feature.editor` as equivalent checks for an enabled package
  feature.
- Custom values use repeatable `--cfg KEY[=VALUE]`. Multiple values for a
  custom key are allowed: a key/value predicate matches if any configured
  value matches, and a bare predicate is true when the boolean key is set.
- **Decision:** allow multiple active values for one custom key. Each
  key/value cfg condition is a membership test against that set.
- **Decision:** custom cfg keys may use dotted paths and must use a
  package/tool namespace to avoid collisions, e.g.
  `mid_engine.render = "vulkan"` or `editor.enabled`.
- Expected custom cfg declarations use Rust's formal
  `--check-cfg=cfg(...)` shape. Activation and declaration are separate.
- **Decision:** durable custom-cfg schemas belong in project/package
  configuration. CLI `--check-cfg=cfg(...)` remains available for ad hoc
  invocations and tooling; CLI `--cfg` activates declared values for one
  build.
- Boolean custom cfg keys are declared with an empty value set
  (`values(none())`); valued keys enumerate permitted values. Dotted names are
  a Ubel extension to Rust's declaration syntax.
- **Decision:** custom numeric cfg keys declare their value type (proposed
  `type = integer`) so ordered comparisons are type-checked and active values
  are validated, rather than inferred from spelling.
- Undeclared custom predicates in source are hard errors (stricter than Rust's
  default warning behavior). Activating an undeclared custom key/value or
  feature is also an error.
- Invalid values for recognized built-in predicates are errors. A known CPU
  feature that is not enabled for the selected target evaluates false.
- No arbitrary environment variables implicitly set cfg values.
- `check`, `run`, and `build` share cfg options and semantics.
- The shared compiler pipeline owns cfg evaluation; frontends provide their
  target/configuration context. Proposed defaults: CLI uses host/native target
  and debug profile; browser playground uses Wasm; LSP uses project settings
  or falls back to host/debug.
- A shared `--profile NAME` option defaults to `debug` and sets cfg's profile
  only. It does not choose LLVM optimization settings.
- **Decision:** `check`, `run`, and `build` share `--target TRIPLE` and
  `--cpu MODEL` configuration so their `target.*` contexts match. Defaults are
  the host target and portable CPU baseline.
- **Decision:** `build.profile` accepts arbitrary profile names supplied by
  the build, including custom names such as `"shipping"` or `"profiling"`;
  `debug` is the proposed CLI default.
- **Decision:** `build.debug_assertions` defaults from the selected profile
  (`debug` enables it; other profiles disable it), with an explicit build
  configuration override.
- **Decision:** `build.test` is true only while compiling a dedicated test
  harness (`ubel test`); it stays false for ordinary `check`, `run`, `build`,
  and `bench` commands.

### Evaluation of `build.test`

Implemented in `crates/core/src/ast/cfg_filter.rs` using three-valued
(`Option<bool>`) evaluation so only `build.test` and boolean compositions
decided by it remove items. Unimplemented predicates (`true`, `false`,
`target.*`, `feature.*`, `build.debug_assertions`, `any()`, `all()`, and
key/value comparisons) return `None` and keep the item intact.

- Filtering runs right after parsing inside `Loader::read` (before module
  loading, linking, and sema) so syntax errors in disabled code are still
  checked, and `@cfg(build.test)` imports are skipped before opening their
  files. `check_source` and `examples/pipeline.rs` filter with
  `build_test = false`.
- `ubel test` passes `build_test = true` via `check_file_with_cfg` and
  `compile_project_with_cfg`. Ordinary `check`, `run`, `build`, and `bench`
  keep `build_test = false`.
- Supported positions: imports, top-level items, struct fields/methods/
  properties, enum variants and struct-variant fields, trait items, `impl`
  methods, and `extend` methods. File-level `package` attributes remain
  future work.
- Note: a `@test` function that calls a `@cfg(build.test)` helper must also
  carry `@cfg(build.test)` so normal builds do not fail with `NAME-001`.
- **Decision:** `build.panic` exposes only strategies supported by the selected
  backend/runtime (initial candidates: `"abort"` and `"unwind"`); unsupported
  values are rejected.
- Target selection describes the compilation destination. A native build
  defaults to the host; cross-compilation uses the selected destination target.
- Portable CPU baseline is the default even for native builds. Selecting the
  native CPU or a higher CPU model must be explicit.
- Exact target-triple predicates are allowed, but should warn as brittle.

### Target namespace

Use dotted hierarchical paths as the canonical source spelling. Rust target
facts and Zig's richer target description should be mapped into one hierarchy,
not exposed as duplicate flat aliases.

Current proposed canonical paths:

| Predicate path | Meaning / notes |
|---|---|
| `target.os` | OS identity, e.g. `"linux"` or `"windows"` |
| `target.os.family` | Broad OS family, e.g. `"unix"`, `"windows"`, or `"wasm"`; no duplicate top-level `unix`/`windows` aliases |
| `target.os.version` | OS version, compared by numeric components |
| `target.os.api_level` | Integer platform API level where applicable, e.g. Android |
| `target.cpu.arch` | CPU architecture |
| `target.cpu.model` | Resolved concrete CPU model; `baseline`/`native` are selection options, not model cfg values |
| `target.cpu.feature` | Multi-valued set of CPU features enabled for code generation |
| `target.cpu.pointer_width` | Pointer width in bits |
| `target.cpu.endian` | `"little"` or `"big"` |
| `target.cpu.atomic` | Multi-valued atomic widths, including `"ptr"` |
| `target.cpu.atomic_aligned` | Multi-valued atomic widths whose alignment matches the primitive |
| `target.abi` | Canonical ABI, e.g. GNU, musl, MSVC |
| `target.abi.variant` | Additional ABI disambiguation when needed |
| `target.vendor` | Target-triple vendor |
| `target.object_format` | Object-file format, useful for backend/FFI specialization |
| `target.triple` | Exact target triple; available with a warning that exact matching is brittle |

The dynamic linker path remains build metadata, not a source cfg predicate.
OS-version comparisons use `=`, `<`, `<=`, `>`, and `>=`, compare numeric
components (`13.10` is later than `13.2`), and treat missing trailing
components as zero (`13.2` equals `13.2.0`). For a target version range,
conditions test the minimum supported/deployment version. Platform-specific
integer API levels use integer comparisons. **Decision:** ordered comparisons
may also be used for declared custom numeric cfg values. String-valued
predicates and ordinary set-valued target properties use presence or equality
membership; ordering strings lexically is not supported.

Recognized target values are validated against the selected target/backend
data. The available target/value catalog is intentionally not hardcoded here:
it should be derived from the compiler's supported target definitions.

The exact leaf syntax for values, bare predicates, paths, and comparisons
remains to be specified. Example intent (not a grammar commitment):

```ubel
@cfg(target.os = "linux")
@cfg(all(target.os.family = "unix", target.cpu.arch = "x86_64"))
@cfg(target.os.version >= "13.2")
@cfg(target.cpu.atomic = "ptr")
```

### CPU feature safety

- `target.cpu.feature = "avx2"` describes a feature enabled in the selected
  compilation target; it does not report whether an arbitrary machine running
  the program supports AVX2.
- Runtime CPU support is a separate capability-detection API.
- The preferred runtime model is for a successful check to produce an opaque,
  non-forgeable, feature-set-specific typed proof token. If a function requires
  multiple CPU features, one combined proof token for the required set is
  preferred over one argument per feature or a proliferation of named token
  types. Safe Ubel code cannot construct one; unsafe construction may be an
  explicit escape hatch.
- A proof for feature set `S` may satisfy a function requiring feature set `R`
  when `R` is a subset of `S`.
- **Decision:** proof requests name a compile-time-known feature set, and the
  returned proof type encodes that set. Runtime-selected string feature sets
  do not produce statically checked proof tokens in the initial API.
- **Decision:** use an argument-style request as the working API shape,
  `Cpu.detect(["avx2", "fma"])`, with the feature list evaluated at compile
  time and reflected in the result's proof type.
- **Decision:** requesting an unknown feature or a feature incompatible with
  the selected architecture/backend on a specialized function is a
  compile-time error.
- **Decision:** resolve CPU-feature dependencies transitively using the
  selected target/backend's feature data, so required prerequisites are
  included in validation and proof coverage without requiring users to list
  every implied feature.
- **Decision:** pass the proof explicitly as a function parameter. The required
  capability remains visible in the function signature and call site.
- **Decision:** the compiler checks that the function's explicit proof
  parameter covers every feature listed by `@target_feature`; a missing or
  insufficient proof parameter is a compile-time error.
- **Decision:** proof tokens are opaque, zero-state evidence and may be copied,
  sent, and shared across threads and async tasks (`Copy`/`Send`/`Sync`-like).
  They do not represent a CPU pin, lock, or other resource.
- **Decision:** provide an explicitly unsafe escape hatch,
  conceptually `unsafe Cpu.assume_supported([...])`, for code with an external
  guarantee. The caller is responsible for ensuring the features are truly
  usable; violating that contract may execute unsupported instructions.
- Detection must be safe across process/thread migration: a token represents a
  feature usable across the process, not merely on the current CPU core.
- **Decision:** runtime detection may issue a proof token only for a feature
  guaranteed across every CPU the process may run on. If the runtime cannot
  establish that guarantee, it must not issue the token. Per-core-only tokens
  and affinity-pinned execution are not part of the initial model.
- **Decision:** detection checks effective process usability, including any
  required OS-managed state or support, not merely raw CPU feature bits.
- **Decision:** runtime detection returns a `Result<Proof, DetectionError>`.
  Unsupported requested features and failures to perform detection are
  reported through the error result, rather than using `Option` for the
  unsupported case.
- **Decision:** `DetectionError` distinguishes an unsupported feature set
  (expected fallback path) from detection unavailable/platform failure
  (exceptional path).
- **Decision:** the user-facing `Cpu.detect(...)` API belongs in Ubel's
  standard library, backed by compiler/runtime target-specific primitives.
- **Decision:** prefer per-function feature opt-in with checked calls, while
  keeping the global target at the portable baseline. Defer implementation
  until the backend can enforce the feature boundary reliably.
- **Decision:** declare function-required features with an attribute before
  the function, using the proposed form
  `@target_feature(cpu = ["avx2", "fma"])`. This is the preferred spelling;
  parser and type-system details remain to be designed.
- **Decision:** initially permit the attribute on free functions and inherent
  methods. Defer trait declarations and trait impl methods until feature
  requirements in trait contracts have a design.
- The compiler must keep specialized instructions out of callers and unrelated
  code. The function/call/closure/function-pointer rules and runtime proof
  design need to be specified before implementation.
- **Decision:** inlining specialized code into a caller is allowed when the
  call has a statically verified proof for the complete required feature set.
  The compiler/backend must preserve that proof-gated execution guarantee;
  target-feature metadata alone is not sufficient justification to inline.
- **Decision:** if a specialized function is used as a function value, its
  function-value type carries the required feature set; indirect invocation
  still requires a matching proof. This is the intended long-term rule, subject
  to the type-system and backend support needed to enforce it.
- **Decision:** closures created inside a `@target_feature` function inherit
  that function's required feature set, and their function-value type carries
  the inherited requirement.

Two candidate designs:

**Global target feature only:** If AVX2 is not enabled for the selected target,
AVX2-specific code is excluded. A global AVX2 target setting may allow the
compiler to emit AVX2 in ordinary code, so it is unsafe for a binary intended
to run on unknown older CPUs. This is straightforward, but limits safe
multi-versioning.

**Chosen direction — per-function opt-in with checked calls:** The binary uses
a portable baseline globally; a function requests AVX2 locally; codegen
specializes just that function; and calls require the proof token returned by
runtime detection. This supports safe multi-versioning in principle, but the
compiler must ensure specialized instructions do not leak into callers or
other code, and its call/closure/function-pointer rules need careful design
and backend support. This is the preferred design direction, not permission to
implement before those safety rules and backend guarantees are established.

The attribute form is the preferred syntax; API names and type-system details
remain illustrative:

```ubel
@target_feature(cpu = ["avx2"])
fn transform_avx2(token: Cpu.Proof<["avx2"]>, data: Buffer) {
    // AVX2-specialized implementation
}

fn transform(data: Buffer) {
    match Cpu.detect(["avx2"]) {
        Ok(proof) => transform_avx2(proof, data),
        Err(DetectionError.UnsupportedFeatureSet) => transform_portable(data),
        Err(error) => handle_detection_failure(error),
    }
}
```

This checked per-function design is the chosen direction because it supports
portable applications while permitting optimized paths when runtime
capabilities are proven. The global-target design remains a build option for
applications that intentionally require a specific CPU, with clear portability
warnings.

## User-defined attributes

This is related language/tooling design, not cfg evaluation itself.

- Custom attributes currently parse and are preserved in AST nodes; preservation
  alone does not make an attribute executable or automatically enforced.
- The chosen direction is to support both declarative user-defined attributes
  and namespaced tool metadata over time.
- First step: declarative metadata (argument schema, permitted targets,
  multiplicity, and optional reflection/tool visibility), with Mid Engine,
  editor, or compiler tooling consuming it.
- Later: compiler extensions/code generation if there is a concrete need.
- Exact declaration syntax, runtime reflection, duplicate/inheritance rules,
  and extension security/isolation remain open.

Illustrative declaration and use (not a committed grammar):

```ubel
@attribute(target = "struct", allow_multiple = false)
struct RequireComponent {
    pub let component: type
}

@RequireComponent(Collider2D)
struct Player {}
```

Namespaced metadata can complement it:

```ubel
@mid_engine.require_component(Collider2D)
struct Player {}
```

## Research references

- Rust Reference, [conditional compilation](https://doc.rust-lang.org/reference/conditional-compilation.html),
  [procedural macros](https://doc.rust-lang.org/reference/procedural-macros.html),
  and [tool attributes](https://doc.rust-lang.org/reference/attributes.html#tool-attributes).
- Zig, [`Target`](https://github.com/ziglang/zig/blob/master/lib/std/Target.zig),
  [`Target.Query`](https://github.com/ziglang/zig/blob/master/lib/std/Target/Query.zig),
  and [language reference](https://github.com/ziglang/zig/blob/master/doc/langref.html.in).
- Swift, [conditional compilation](https://github.com/swiftlang/swift-book/blob/main/TSPL.docc/ReferenceManual/Statements.md).
- Go, [build constraints](https://go.dev/doc/go1.17#build-constraints).

### Evaluation and filtering

Full non-LLVM `@cfg` and `@cfg_attr` semantics are implemented in
`crates/core/src/ast/cfg_filter.rs` with dedicated `CFG-001` through `CFG-008`
diagnostics in `crates/core/src/error_management/errors/cfg/mod.rs`.

Locked-in behavior:

- Operators: `=`, `==`, `!=`, `<`, `<=`, `>`, and `>=` are accepted.
  Ordered comparisons apply to `target.os.version` (numeric component
  comparison), `target.os.api_level`, `target.cpu.pointer_width`, and declared
  custom integer keys (`--check-cfg key=int` or integer value sets).
- Undeclared custom keys and features: hard error (`CFG-003`) unless declared
  via `--check-cfg` (`KEY`, `KEY=V1,V2`, `KEY=int`, `feature=A,B`, or
  `feature.A`).
- Package-line `@cfg`: a false predicate on an imported module drops that
  module from the module graph before linking. A false predicate on the entry
  file is a hard error (`CFG-006`).
- Target catalog: host OS and architecture only until LLVM cross-compilation
  lands. Non-host `--target TRIPLE` values fail with `CFG-005`.
- Brittleness warning: matching `target.triple` emits non-fatal warning
  `CFG-008` (`Severity::Warning`).
- `@cfg_attr` expansion: runs recursively (depth limit 32, `CFG-007`),
  supports generating `cfg(...)`, `cfg_attr(...)`, and `tier(...)`, and passes
  all other expanded attributes through to later phases.
- Shared CLI flags: `check`, `run`, `build`, `test`, `bench`, `debug-ast`, and
  `debug-symbols` all accept `--profile`, `--debug-assertions`, `--panic`,
  `--target`, `--cpu`, `--check-cfg`, `--feature`, `--features`, and `--cfg`.

## Open decisions / implementation work

1. Per-function CPU-feature call-graph, closure, function-pointer, inlining,
   and unsafe rules, plus backend guarantees for keeping specialized
   instructions isolated.
2. Runtime CPU detection API and proof-token types. Heterogeneous systems use
   the process-wide safe intersection rule above; detection must fail
   conservatively if that guarantee cannot be established.
3. Confirmation of the choices listed under "Syntax".
4. Exact target catalog/value validation and target-triple/CPU-model
   configuration CLI.
5. Formal `--check-cfg=cfg(...)` grammar and custom cfg declaration scoping,
   including how declared numeric values are represented.
6. User-defined attribute declaration grammar, reflection, metadata validation,
   and tool integration.
7. Diagnostics and fixtures for cfg parsing, evaluation, filtering, and
    cross-frontend consistency.
8. Module-phase package-line cfg behavior and dependency package feature
    selection.
