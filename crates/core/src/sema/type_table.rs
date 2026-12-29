// src/sema/type_table.rs
//! Type representation used during semantic analysis.
//!
//! This is distinct from `ast::types::Type<'ast>` (which is the *syntactic*
//! type written by the programmer). `SemaType` is the *semantic* type after
//! resolution: type variables have been eliminated, aliases expanded,
//! and arena lifetimes tracked.
//!
//! # Why two type representations?
//!
//! `ast::types::Type<'ast>` is exactly what the parser produced — it may
//! contain unresolved names (`TypeKind::Named { path: ["Foo"], .. }`),
//! infer placeholders (`TypeKind::Infer`), and unevaluated generics.
//!
//! `SemaType` is what the type checker produces after it has resolved all of
//! those. A `TypeId` is a cheap integer handle into the `TypeTable`.

#![allow(dead_code)]

use std::collections::HashMap;
use crate::sema::symbol_table::{DefId, SymbolTable};

// ── TypeId ────────────────────────────────────────────────────────

/// A stable integer handle for a semantic type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeId(pub usize);

impl TypeId {
    /// Sentinel for "we don't know yet" or "this expression had an error."
    pub const ERROR: TypeId = TypeId(usize::MAX);

    pub fn is_error(self) -> bool { self.0 == usize::MAX }
}

// ── Arena lifetime tracking ───────────────────────────────────────

/// A unique identity for one arena created by a `with arena` block.
/// Used to track which values carry arena references.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArenaId(pub usize);

/// A unique identity for one pool created by a `with pool<T>(count)` block
/// — MEMORY_MODEL.md §10/§11. Structurally identical to `ArenaId` (both
/// are opaque scope identities compared for equality only), kept as a
/// distinct type rather than reusing `ArenaId` outright so `PoolRef`
/// values render and report as "&pool"/"with pool<...>(...)" instead of
/// silently mislabeling every pool diagnostic as an arena one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PoolId(pub usize);

/// Which kind of scope a value is bound to — used only by
/// `scope_ref_kind` to pick the right diagnostic (arena vs pool) without
/// duplicating the recursive walk twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind { Arena, Pool }

// ── Semantic type ─────────────────────────────────────────────────

/// A fully-resolved semantic type.
///
/// Note: this is an owned, heap-allocated structure (not arena-allocated)
/// because it lives in the `TypeTable` which outlives any individual AST.
/// The built-in synchronisation types (docs/ASYNC_SYNC_DESIGN.md, AS5). They share one `SemaType`
/// variant, `SemaType::Sync { kind, args }`, so that adding one (`Mutex`, `Channel`, `Barrier`...) in
/// a later slice of AS5 adds a kind here and no new match arms across the checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncKind {
    /// `Atomic<T>`: an integer or a `bool` that threads read and change without a lock.
    Atomic,
    /// `Mutex<T>` (AS5b): one holder at a time, through a guard.
    Mutex,
    /// `RwLock<T>` (AS5b): many readers or one writer, through guards.
    RwLock,
    /// `AsyncMutex<T>` (AS5e part 2): a `Mutex` whose lock is awaited, and whose guard may be held across an
    /// `await`.
    AsyncMutex,
    /// `Channel<T>` (AS5c): a queue that tasks send values into and receive values from.
    Channel,
    /// `Condvar` (AS5d): the queue of tasks that wait for a change under a `Mutex`.
    Condvar,
    /// `Semaphore` (AS5d): a count of permits that tasks acquire and release.
    Semaphore,
    /// `Barrier` (AS5d): holds each task until a number of them have arrived.
    Barrier,
    /// What `Task.scope()` gives (AS6): the tasks spawned in it are waited for at the end of its `using`
    /// block. It cannot be written as a type, and it is neither `Send` nor `Sync`.
    Scope,
    /// What `m.lock()` gives: the lock, held until the `using` block that binds it ends.
    MutexGuard,
    /// What `rw.read()` gives.
    RwLockReadGuard,
    /// What `rw.write()` gives.
    RwLockWriteGuard,
    /// What `await m.lock()` of an `AsyncMutex` gives: held until the `using` block that binds it ends, and
    /// allowed to stay held across an `await`.
    AsyncMutexGuard,
}

impl SyncKind {
    /// The name the program writes.
    pub fn name(self) -> &'static str {
        match self {
            SyncKind::Atomic            => "Atomic",
            SyncKind::Mutex             => "Mutex",
            SyncKind::RwLock            => "RwLock",
            SyncKind::AsyncMutex        => "AsyncMutex",
            SyncKind::Channel           => "Channel",
            SyncKind::Condvar           => "Condvar",
            SyncKind::Semaphore         => "Semaphore",
            SyncKind::Barrier           => "Barrier",
            SyncKind::Scope             => "Scope",
            SyncKind::MutexGuard        => "MutexGuard",
            SyncKind::RwLockReadGuard   => "RwLockReadGuard",
            SyncKind::RwLockWriteGuard  => "RwLockWriteGuard",
            SyncKind::AsyncMutexGuard   => "AsyncMutexGuard",
        }
    }

    /// How many type arguments the name takes: `Atomic<T>` takes one, `Barrier` takes none.
    pub fn arity(self) -> usize {
        match self {
            SyncKind::Condvar | SyncKind::Semaphore | SyncKind::Barrier | SyncKind::Scope => 0,
            _ => 1,
        }
    }

    /// The kind that the written name stands for.
    pub fn from_name(name: &str) -> Option<SyncKind> {
        match name {
            "Atomic"           => Some(SyncKind::Atomic),
            "Mutex"            => Some(SyncKind::Mutex),
            "RwLock"           => Some(SyncKind::RwLock),
            "AsyncMutex"      => Some(SyncKind::AsyncMutex),
            "Channel"          => Some(SyncKind::Channel),
            "Condvar"          => Some(SyncKind::Condvar),
            "Semaphore"        => Some(SyncKind::Semaphore),
            "Barrier"          => Some(SyncKind::Barrier),
            "MutexGuard"       => Some(SyncKind::MutexGuard),
            "RwLockReadGuard"  => Some(SyncKind::RwLockReadGuard),
            "RwLockWriteGuard" => Some(SyncKind::RwLockWriteGuard),
            "AsyncMutexGuard" => Some(SyncKind::AsyncMutexGuard),
            _ => None,
        }
    }

    /// A guard: it holds a lock, belongs to the thread that took it, and is looked through to what the
    /// lock holds.
    pub fn is_guard(self) -> bool {
        matches!(
            self,
            SyncKind::MutexGuard | SyncKind::RwLockReadGuard | SyncKind::RwLockWriteGuard | SyncKind::AsyncMutexGuard
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SemaType {
    // ── Primitives ──────────────────────────────────────────────
    Int, Uint, Long, Ulong,
    Float, Double,
    Bool, Char, Str, Void,
    I8, I16, I32, I64,
    U8, U16, U32, U64,
    F32, F64, Isize, Usize,

    // ── Composite ───────────────────────────────────────────────
    List(TypeId),
    Dictionary(TypeId, TypeId),
    Set(TypeId),
    Queue(TypeId),
    Stack(TypeId),
    /// `InlineList<T>` — DATASTRUCTURES.md: fixed-capacity, stack/inline
    /// storage, genuinely separate from `List<T>`/`Pool<T>`. Capacity is
    /// deliberately not part of the type (same reasoning as `List<T>`'s
    /// current length not being part of its type either) — it's a
    /// checked, literal-int-only constructor argument instead.
    InlineList(TypeId),
    /// `Linqerizer<T>` — HIGH-tier-only lazy query builder
    /// (`docs/DATASTRUCTURES.md` §6). Obtained via `List<T>.query()`
    /// (`HIGH_ONLY`-gated, same real, tested infrastructure
    /// `MethodInWrongTier`/`TIER-008` already had sitting unused). Never
    /// arena/pool-tagged — the only way to construct one is already
    /// restricted to HIGH tier, so there's no MID-tier tagging case to
    /// handle, unlike every other builtin collection here.
    Linqerizer(TypeId),
    Tuple(Vec<TypeId>),
    Array { len: u64, elem: TypeId },
    Slice(TypeId),
    /// `Pool<T>` — the manager/handle-issuing collection itself, as
    /// opposed to `PoolRef` below (the scope-tag wrapper indicating a
    /// value's lifetime is bound to a specific `with pool<T>(count) { }`
    /// block). MEMORY_MODEL.md §10/§11.
    Pool(TypeId),
    /// `Handle<T>` — a generational `(index, generation)` handle returned
    /// by `Pool<T>.acquire()`. Not itself the stored `T`; `.get(handle)`
    /// on the owning `Pool<T>` resolves it, checked against the slot's
    /// current generation so a stale handle fails safely instead of
    /// silently reading whatever's been written into a reused slot.
    Handle(TypeId),
    /// A raw C pointer, `Ptr<T>` (docs/FFI_DESIGN.md, slice 2): an address that may be NULL, made by `List<T>.as_ptr()`, by
    /// a cast or as the result of an extern fn. It does not keep what it points to alive and its tier is not tracked.
    Ptr(TypeId),

    // ── User-defined ─────────────────────────────────────────────
    /// A resolved named type with generic arguments substituted in.
    Named {
        def:  DefId,
        args: Vec<TypeId>,
    },

    /// A reference to the Nth generic parameter of the struct/enum/fn
    /// currently being declared — e.g. inside `struct Box<T> { value: T }`,
    /// `T`'s field type resolves to `Param(0)`, not a concrete type. Only
    /// ever appears in the *raw* stored signature of a generic
    /// struct/enum/fn (`struct_fields`/`struct_methods`/`enum_variants`/
    /// `SemaType::Function.generic_arity` in `type_infer.rs`); every real
    /// use site substitutes `Param(i) -> args[i]` before a value of this
    /// shape is unified, displayed, or otherwise treated as a concrete
    /// type. See `type_infer.rs`'s `substitute`.
    Param(usize),

    // ── Modifiers ────────────────────────────────────────────────
    /// `T!` — may fail.
    Fallible(TypeId),
    /// `Task<T>` — async result.
    Task(TypeId),
    /// `T?` — optional / nullable.
    Optional(TypeId),
    /// `dyn Trait<args>`: a value of any type that implements the trait, the
    /// type known only at run time. Not a pointer by itself: the tier wrapper
    /// (`GcRef`, `ArenaRef`, `OwnedRef`, `Unique`, ...) comes from where the
    /// value was built, like every other type (MEMORY_MODEL.md section 2).
    Dyn {
        trait_def: DefId,
        args:      Vec<TypeId>,
    },

    // ── References ───────────────────────────────────────────────
    /// A GC-managed reference (HIGH tier).  No lifetime needed.
    GcRef(TypeId),

    /// A reference into an arena.  Carries the `ArenaId` of its origin.
    /// The tier checker uses this to detect cross-boundary escapes.
    ArenaRef {
        arena:   ArenaId,
        mutable: bool,
        inner:   TypeId,
    },

    /// A reference scoped to a `with pool<T>(count) { }` block. Carries
    /// the `PoolId` of its origin — structurally the same escape-boundary
    /// mechanism as `ArenaRef` (MEMORY_MODEL.md §11: "same relationship
    /// `with arena(...)` already has"), kept as its own variant purely so
    /// diagnostics say "&pool"/"with pool<...>(...)" accurately instead
    /// of reusing arena's wording for a different block kind.
    PoolRef {
        pool:    PoolId,
        mutable: bool,
        inner:   TypeId,
    },

    /// A LOW-tier owned reference (borrow-checked in Phase 4).
    OwnedRef {
        mutable: bool,
        inner:   TypeId,
    },

    /// An explicit, user-written reference: `&T`/`ref T` (shared) or
    /// `&mut T`/`ref mut T` (mutable), with an optional named lifetime
    /// (`&L T`/`ref L T`) — surface syntax from `TypeKind::Reference`,
    /// or the result of a `Borrow` expression (`&x`/`ref x`). Orthogonal
    /// to `OwnedRef`/`ArenaRef`/`GcRef`: this is "an alias to a place,"
    /// not "how the pointee's own memory is managed" — `inner` is
    /// whatever `TypeId` the borrowed place already had, tier wrapper
    /// and all. `lifetime` is carried through and (as of the well-
    /// formedness pass, sema/lifetime_check.rs) checked to be a real
    /// declared name, but not yet checked against real usage: the
    /// actual outlives/subset fixed point is still the borrow checker's
    /// job, still unbuilt (see docs/MEMORY_MODEL.md §9).
    Reference {
        mutable:  bool,
        lifetime: Option<String>,
        inner:    TypeId,
    },

    // ── Ownership model ─────────────────────────────────────────
    // `Unique<T>`/`Shared<T>`/`SyncShared<T>` — DATASTRUCTURES.md
    // "Decisions locked in"; MEMORY_MODEL.md §9. Orthogonal to the tier
    // wrappers (`GcRef`/`ArenaRef`/`OwnedRef`/`PoolRef` answer "where does
    // this value's memory live"), the same relationship `Reference` above
    // already has to them: this axis answers "who owns it and how," not
    // "where does it live." A `Unique<T>` is not itself a place-alias or a
    // tier tag — it can appear as a struct field, a return type, or be
    // wrapped in any of the tier/reference wrappers above it, same as any
    // other type. Move *enforcement* (the actual borrow-checker pass that
    // reads this to reject a used-after-moved `Unique<T>`) is still
    // unbuilt — this lands the type only, per facts.rs's own note that
    // building move tracking against an unsettled ownership-type story
    // would mean building it twice.
    //
    // No dedicated `TypeKind` variant exists for these (unlike
    // `List`/`Set`/`Queue`/etc.) — plain `Identifier<Args>` parsing
    // already produces exactly the shape needed
    // (`TypeKind::Named { path: ["Unique"], args: [T] }`), so
    // `ast_type_to_sema` special-cases the three names directly instead
    // of adding parser surface for something the grammar already parses.
    //
    // Single-owner, move-only (`Box<T>`-shaped). No `mutable` field of its
    // own — mutability of a `Unique`-owned value is a property of its
    // *binding* (`let` vs `let mut`), not of the wrapper, matching how a
    // plain (unwrapped) value's mutability already works.
    Unique(TypeId),
    /// Reference-counted, shared, clone-based (`Rc<T>`-shaped). Multiple
    /// owners are legitimate by construction, so this is never subject to
    /// move-checking the way `Unique<T>` is — cloning, not moving, is the
    /// operation that matters here.
    Shared(TypeId),
    /// Atomically reference-counted, shared, `Send`+`Sync` (`Arc<T>`-
    /// shaped). Same non-move semantics as `Shared<T>`; kept as a
    /// distinct variant (not a `Shared<T>` with a flag) purely so
    /// diagnostics and any future `Send`/`Sync` boundary check can name it
    /// accurately, same reasoning `PoolRef` was kept distinct from
    /// `ArenaRef` for.
    SyncShared(TypeId),

    /// A built-in synchronisation type (AS5): `Atomic<T>` now; the locks, `Condvar`, `Semaphore`,
    /// `Barrier` and `Channel` later. The handle is shared when it is cloned or sent to a task, so
    /// every kind is `Send` and `Sync` as far as its contents are.
    Sync { kind: SyncKind, args: Vec<TypeId> },

    /// A length of time (AS5e): unsigned nanoseconds, copied like an `int`.
    Duration,
    /// A point on the monotonic clock (AS5e), copied like an `int`.
    Instant,
    /// Criterion-style benchmark harness passed to `@bench fn(b: Bencher)` (TB3).
    Bencher,

    // ── Function types ───────────────────────────────────────────
    Function {
        params:      Vec<TypeId>,
        return_type: TypeId,
        is_fallible: bool,
        /// How many of the *declaring* fn/method's own generic params
        /// (`fn identity<T>(x: T) T`) appear as `Param(i)` placeholders
        /// inside `params`/`return_type`. Zero for non-generic functions,
        /// closures, and bare `fn(int) bool` type annotations — those
        /// never contain a `Param`. A call site uses this to know how
        /// many fresh `Var`s to allocate before substituting, without
        /// having to re-scan `params`/`return_type` for the highest
        /// `Param` index actually used (a param declared but never
        /// referenced in a signature, e.g. only used inside the body,
        /// would otherwise be invisible to that scan).
        generic_arity: usize,
        /// The value of a function declared in the program, as against a closure or a function held
        /// in a parameter, a field or a mutable variable. A declared function can be sent to a task
        /// (`Send`) and the others cannot (AS4b). Unification ignores it, and a variable never takes
        /// it up (`erase_declared`), so a closure never ends up typed as a declared function.
        declared: bool,
    },

    // ── Inference variables ──────────────────────────────────────
    /// An unsolved type variable — replaced by unification.
    Var(u32),

    // ── Null / unknown ───────────────────────────────────────────
    Null,
    Unknown,
}

impl SemaType {
    /// Returns which scope kind (arena or pool), if any, this type — or
    /// anything it contains — is bound to. Used by the tier checker both
    /// to detect cross-boundary escapes (formerly `contains_arena_ref`,
    /// generalized in MEMORY_MODEL.md §11 to also recognize `PoolRef`)
    /// and to pick the accurately-worded diagnostic at the call site,
    /// since arena and pool escapes are reported through different
    /// `TierError` variants.
    pub fn scope_ref_kind(&self, table: &TypeTable) -> Option<ScopeKind> {
        match self {
            SemaType::ArenaRef { .. } => Some(ScopeKind::Arena),
            SemaType::PoolRef { .. }  => Some(ScopeKind::Pool),
            SemaType::List(t)
            | SemaType::Set(t)
            | SemaType::Queue(t)
            | SemaType::Stack(t)
            | SemaType::InlineList(t)
            | SemaType::Linqerizer(t)
            | SemaType::Slice(t)
            | SemaType::Fallible(t)
            | SemaType::Task(t)
            | SemaType::Optional(t)
            | SemaType::GcRef(t)
            | SemaType::Pool(t)
            | SemaType::Handle(t)
            | SemaType::OwnedRef { inner: t, .. }
            | SemaType::Reference { inner: t, .. }
            | SemaType::Unique(t)
            | SemaType::Shared(t)
            | SemaType::SyncShared(t) => {
                table.get(*t).scope_ref_kind(table)
            }
            SemaType::Dictionary(k, v) => {
                table.get(*k).scope_ref_kind(table)
                    .or_else(|| table.get(*v).scope_ref_kind(table))
            }
            SemaType::Tuple(ts) => ts.iter().find_map(|t| table.get(*t).scope_ref_kind(table)),
            SemaType::Dyn { args, .. } | SemaType::Sync { args, .. } => {
                args.iter().find_map(|t| table.get(*t).scope_ref_kind(table))
            }
            SemaType::Named { args, .. } => {
                args.iter().find_map(|t| table.get(*t).scope_ref_kind(table))
            }
            SemaType::Function { params, return_type, .. } => {
                params.iter().find_map(|t| table.get(*t).scope_ref_kind(table))
                    .or_else(|| table.get(*return_type).scope_ref_kind(table))
            }
            _ => None,
        }
    }

    /// A short human-readable name for error messages.
    ///
    /// Every variant is handled explicitly — no catch-all. A prior version
    /// of this function fell through a `_ => "<type>".into()` arm for
    /// anything past the handful of variants written out by hand, which
    /// silently produced the useless literal string `<type>` in real user-
    /// facing diagnostics for `Dictionary`, `Queue`, `Stack`, `Set`, `Tuple`,
    /// `Array`, `Slice`, `Named` (every struct/enum!), `GcRef`, `OwnedRef`,
    /// `Function` (every closure!), and every fixed-width numeric alias.
    /// Caught via `err_arena_escapes_closure_capture.ubl` rendering
    /// `&arena <type>` instead of a real function-type string. Composite
    /// arms recurse with `display(table, symbols)`, so nesting (e.g. a
    /// `List<Dictionary<string, Foo>>`) resolves all the way down instead
    /// of bottoming out at the first unhandled inner type.
    pub fn display(&self, table: &TypeTable, symbols: &SymbolTable) -> String {
        match self {
            SemaType::Int     => "int".into(),
            SemaType::Uint    => "uint".into(),
            SemaType::Long    => "long".into(),
            SemaType::Ulong   => "ulong".into(),
            SemaType::Float   => "float".into(),
            SemaType::Double  => "double".into(),
            SemaType::Bool    => "bool".into(),
            SemaType::Char    => "char".into(),
            SemaType::Str     => "string".into(),
            SemaType::Void    => "void".into(),
            SemaType::Duration => "Duration".into(),
            SemaType::Instant  => "Instant".into(),
            SemaType::Bencher  => "Bencher".into(),
            SemaType::Null    => "null".into(),

            SemaType::I8    => "i8".into(),
            SemaType::I16   => "i16".into(),
            SemaType::I32   => "i32".into(),
            SemaType::I64   => "i64".into(),
            SemaType::U8    => "u8".into(),
            SemaType::U16   => "u16".into(),
            SemaType::U32   => "u32".into(),
            SemaType::U64   => "u64".into(),
            SemaType::F32   => "f32".into(),
            SemaType::F64   => "f64".into(),
            SemaType::Isize => "isize".into(),
            SemaType::Usize => "usize".into(),

            SemaType::List(t)  => format!("List<{}>", table.get(*t).display(table, symbols)),
            SemaType::Set(t)   => format!("Set<{}>", table.get(*t).display(table, symbols)),
            SemaType::Queue(t) => format!("Queue<{}>", table.get(*t).display(table, symbols)),
            SemaType::Stack(t) => format!("Stack<{}>", table.get(*t).display(table, symbols)),
            SemaType::InlineList(t) => format!("InlineList<{}>", table.get(*t).display(table, symbols)),
            SemaType::Linqerizer(t) => format!("Linqerizer<{}>", table.get(*t).display(table, symbols)),
            SemaType::Slice(t) => format!("[]{}", table.get(*t).display(table, symbols)),

            SemaType::Dictionary(k, v) => format!(
                "Dictionary<{}, {}>",
                table.get(*k).display(table, symbols),
                table.get(*v).display(table, symbols),
            ),

            SemaType::Tuple(ts) => format!(
                "({})",
                ts.iter()
                    .map(|t| table.get(*t).display(table, symbols))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),

            SemaType::Array { len, elem } =>
                format!("[{}]{}", len, table.get(*elem).display(table, symbols)),

            SemaType::Dyn { trait_def, args } => {
                let name = &symbols.lookup(*trait_def).name;
                if args.is_empty() {
                    format!("dyn {}", name)
                } else {
                    format!(
                        "dyn {}<{}>",
                        name,
                        args.iter()
                            .map(|t| table.get(*t).display(table, symbols))
                            .collect::<Vec<_>>()
                            .join(", "),
                    )
                }
            }

            SemaType::Optional(t) => format!("{}?", table.get(*t).display(table, symbols)),
            SemaType::Fallible(t) => format!("{}!", table.get(*t).display(table, symbols)),
            SemaType::Task(t)     => format!("Task<{}>", table.get(*t).display(table, symbols)),

            SemaType::ArenaRef { inner, .. } =>
                format!("&arena {}", table.get(*inner).display(table, symbols)),
            SemaType::PoolRef { inner, .. } =>
                format!("&pool {}", table.get(*inner).display(table, symbols)),
            SemaType::Pool(t) =>
                format!("Pool<{}>", table.get(*t).display(table, symbols)),
            SemaType::Handle(t) =>
                format!("Handle<{}>", table.get(*t).display(table, symbols)),
            SemaType::Ptr(t) =>
                format!("Ptr<{}>", table.get(*t).display(table, symbols)),

            // `apply_receiver_wrap` never actually constructs this (Gc is
            // the implicit default: "no wrapper" already means GC-tier —
            // see that function's doc comment). Previously this was also
            // the accidental landing spot for user-written `&T` (a stub
            // bug in `ast_type_to_sema` — see git history / TYPE-114's
            // introduction) — that's fixed now, `TypeKind::Reference`
            // produces a real `SemaType::Reference` (below) instead, so
            // this arm is genuinely GC-tier-only again.
            SemaType::GcRef(t) => format!("&{}", table.get(*t).display(table, symbols)),

            // No surface syntax exists yet — LOW-tier borrow *checking*
            // (the actual move/loan enforcement pass) is still unbuilt
            // (see MEMORY_MODEL.md §9). Nothing in a currently-valid
            // program can construct this yet; provisional rendering only.
            SemaType::OwnedRef { mutable: true,  inner } =>
                format!("&own mut {}", table.get(*inner).display(table, symbols)),
            SemaType::OwnedRef { mutable: false, inner } =>
                format!("&own {}", table.get(*inner).display(table, symbols)),

            // The real, live rendering for user-written `&T`/`ref T` and
            // `&mut T`/`ref mut T` — always shown in symbol form
            // regardless of which spelling the author used, same
            // convention as `and`/`&&` diagnostics staying consistent.
            SemaType::Reference { mutable: true, lifetime, inner } => match lifetime {
                Some(l) => format!("&{} mut {}", l, table.get(*inner).display(table, symbols)),
                None    => format!("&mut {}", table.get(*inner).display(table, symbols)),
            },
            SemaType::Reference { mutable: false, lifetime, inner } => match lifetime {
                Some(l) => format!("&{} {}", l, table.get(*inner).display(table, symbols)),
                None    => format!("&{}", table.get(*inner).display(table, symbols)),
            },

            SemaType::Unique(t) =>
                format!("Unique<{}>", table.get(*t).display(table, symbols)),
            SemaType::Shared(t) =>
                format!("Shared<{}>", table.get(*t).display(table, symbols)),
            SemaType::SyncShared(t) =>
                format!("SyncShared<{}>", table.get(*t).display(table, symbols)),
            SemaType::Sync { kind, args } => {
                if args.is_empty() {
                    kind.name().to_string()
                } else {
                    format!(
                        "{}<{}>",
                        kind.name(),
                        args.iter().map(|t| table.get(*t).display(table, symbols)).collect::<Vec<_>>().join(", "),
                    )
                }
            }

            SemaType::Named { def, args } => {
                let name = &symbols.lookup(*def).name;
                if args.is_empty() {
                    name.clone()
                } else {
                    format!(
                        "{}<{}>",
                        name,
                        args.iter()
                            .map(|t| table.get(*t).display(table, symbols))
                            .collect::<Vec<_>>()
                            .join(", "),
                    )
                }
            }

            SemaType::Function { params, return_type, is_fallible, .. } => format!(
                "fn({}) {}{}",
                params.iter()
                    .map(|t| table.get(*t).display(table, symbols))
                    .collect::<Vec<_>>()
                    .join(", "),
                table.get(*return_type).display(table, symbols),
                if *is_fallible { "!" } else { "" },
            ),

            // Should always be substituted away before display() sees it
            // (see the `Param` variant's own doc comment) — this arm is a
            // safety net, not an expected real-diagnostic rendering.
            SemaType::Param(i) => format!("<generic param #{}>", i),

            SemaType::Var(n) => format!("?T{}", n),
            SemaType::Unknown => "<unknown>".into(),
        }
    }
}

// ── TypeTable ────────────────────────────────────────────────────

/// What `TypeTable::get` returns for `TypeId::ERROR`.
static UNKNOWN_TYPE: SemaType = SemaType::Unknown;

/// The flat table of all semantic types, indexed by `TypeId`.
///
/// Interning: `intern` checks whether an identical `SemaType` already exists
/// and returns the existing `TypeId` if so.  This keeps the table small and
/// makes equality checks O(1) (just compare `TypeId`s).
#[derive(Debug, Default)]
pub struct TypeTable {
    types:  Vec<SemaType>,
    /// Reverse map for interning.
    intern: HashMap<Internable, TypeId>,
    /// Counter for fresh type variables.
    next_var: u32,
}

/// The subset of `SemaType` variants that support O(1) structural interning.
/// Complex variants (Tuple, Named, …) are inserted without interning.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Internable {
    Int, Uint, Long, Ulong,
    Float, Double, Bool, Char, Str, Void,
    I8, I16, I32, I64, U8, U16, U32, U64,
    F32, F64, Isize, Usize,
    Null, Unknown, Duration, Instant, Bencher,
    /// `SemaType::Param(usize)` — see that variant's own doc comment.
    /// Interned by index alone (not per-declaration), so `Param(0)`
    /// inside one generic decl's stored signature and `Param(0)`
    /// rebuilt in a later pass over the *same* decl (e.g.
    /// `collect_struct_sig`'s vs. `infer_struct_bodies`'s own
    /// independently-built placeholder set) are the identical `TypeId`
    /// rather than merely equal-by-value — required for `unify`'s `a ==
    /// b` fast path (and everything downstream of it) to recognize two
    /// references to "the enclosing decl's own Nth generic param" as
    /// trivially the same type. Safe to share globally across unrelated
    /// decls too: a `Param` placeholder never leaks into a value's real,
    /// finished type — every real use site substitutes concrete args in
    /// before the result is unified against anything from a different
    /// decl's scope (GENERICS_RULES.md).
    Param(usize),
    List(TypeId),
    Optional(TypeId),
    Fallible(TypeId),
    Task(TypeId),
    Slice(TypeId),
}

impl TypeTable {
    pub fn new() -> Self { TypeTable::default() }

    /// Insert a new type unconditionally and return its `TypeId`.
    /// Prefer `intern` for primitive and simple composite types.
    pub fn insert(&mut self, ty: SemaType) -> TypeId {
        let id = TypeId(self.types.len());
        self.types.push(ty);
        id
    }

    /// Insert a type with interning — returns the existing `TypeId` if this
    /// exact type has been seen before.
    pub fn intern(&mut self, ty: SemaType) -> TypeId {
        let key: Option<Internable> = match &ty {
            SemaType::Int     => Some(Internable::Int),
            SemaType::Uint    => Some(Internable::Uint),
            SemaType::Long    => Some(Internable::Long),
            SemaType::Ulong   => Some(Internable::Ulong),
            SemaType::Float   => Some(Internable::Float),
            SemaType::Double  => Some(Internable::Double),
            SemaType::Bool    => Some(Internable::Bool),
            SemaType::Char    => Some(Internable::Char),
            SemaType::Str     => Some(Internable::Str),
            SemaType::Void    => Some(Internable::Void),
            SemaType::Duration => Some(Internable::Duration),
            SemaType::Instant  => Some(Internable::Instant),
            SemaType::Bencher  => Some(Internable::Bencher),
            // BUG FIX (TYPE-101 "expected u8, found u8" et al.) — these
            // eight sized-integer/float variants were declared on
            // `Internable` itself (and on `SemaType`) but never actually
            // matched here, so `intern(SemaType::U8)` (and I8/I16/I32/I64/
            // U16/U32/U64/F32/F64/Isize/Usize) always fell through to the
            // unconditional `self.insert(ty)` at the bottom of this
            // function — a fresh, non-deduplicated `TypeId` on every call.
            // Two independently-built `SemaType::U8`s (e.g. a fn param's
            // declared type vs. an `as u8` cast's target type, both routed
            // through `ast_type_to_sema`) therefore never compared equal
            // via `unify`'s `a == b` fast path, and `structurally_compatible`
            // has no fallback arm for two matching bare primitives either
            // (by design — see its own doc comment), so `unify` fell all
            // the way through to a real `TypeMismatch`, with both sides
            // displaying identically since `display_type` only reads the
            // `SemaType` variant, not the `TypeId`. Same bug class as the
            // `structurally_compatible`/`substitute` gaps documented
            // elsewhere in this file and in `type_infer.rs` — a type
            // added to the enum but not fully wired into every consumer.
            SemaType::I8      => Some(Internable::I8),
            SemaType::I16     => Some(Internable::I16),
            SemaType::I32     => Some(Internable::I32),
            SemaType::I64     => Some(Internable::I64),
            SemaType::U8      => Some(Internable::U8),
            SemaType::U16     => Some(Internable::U16),
            SemaType::U32     => Some(Internable::U32),
            SemaType::U64     => Some(Internable::U64),
            SemaType::F32     => Some(Internable::F32),
            SemaType::F64     => Some(Internable::F64),
            SemaType::Isize   => Some(Internable::Isize),
            SemaType::Usize   => Some(Internable::Usize),
            SemaType::Null    => Some(Internable::Null),
            SemaType::Unknown => Some(Internable::Unknown),
            SemaType::Param(i) => Some(Internable::Param(*i)),
            SemaType::List(t) => Some(Internable::List(*t)),
            SemaType::Optional(t) => Some(Internable::Optional(*t)),
            SemaType::Fallible(t) => Some(Internable::Fallible(*t)),
            SemaType::Task(t)     => Some(Internable::Task(*t)),
            SemaType::Slice(t)    => Some(Internable::Slice(*t)),
            _ => None,
        };

        if let Some(k) = key {
            if let Some(&existing) = self.intern.get(&k) {
                return existing;
            }
            let id = TypeId(self.types.len());
            self.types.push(ty);
            self.intern.insert(k, id);
            return id;
        }

        self.insert(ty)
    }

    /// Retrieve a type by its `TypeId`. Panics on an invalid id.
    ///
    /// `TypeId::ERROR` is not an index: it marks a type whose error was already
    /// reported (`*5`, `await 5`), and every consumer that forgot to test for it
    /// used to index past the end of the table (a compiler panic, "index out of
    /// bounds"). It reads as an unknown type here, which every consumer already
    /// treats leniently and without a second diagnostic.
    pub fn get(&self, id: TypeId) -> &SemaType {
        if id.is_error() { return &UNKNOWN_TYPE; }
        &self.types[id.0]
    }

    /// Allocate a fresh type-inference variable.
    pub fn fresh_var(&mut self) -> TypeId {
        let var_id = self.next_var;
        self.next_var += 1;
        self.insert(SemaType::Var(var_id))
    }

    /// Return the well-known `TypeId` for a primitive.
    /// Call this after the table has been seeded with `seed_builtins`.
    pub fn builtin_int(&mut self)    -> TypeId { self.intern(SemaType::Int) }
    pub fn builtin_bool(&mut self)   -> TypeId { self.intern(SemaType::Bool) }
    pub fn builtin_str(&mut self)    -> TypeId { self.intern(SemaType::Str) }
    pub fn builtin_void(&mut self)   -> TypeId { self.intern(SemaType::Void) }
    pub fn builtin_float(&mut self)  -> TypeId { self.intern(SemaType::Float) }
    pub fn builtin_double(&mut self) -> TypeId { self.intern(SemaType::Double) }
    pub fn builtin_char(&mut self)   -> TypeId { self.intern(SemaType::Char) }
    pub fn builtin_null(&mut self)   -> TypeId { self.intern(SemaType::Null) }
              }
