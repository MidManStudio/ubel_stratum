// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum.md, section "interpreter/eval/mod.rs"
// ============================================================================
// src/interpreter/eval/mod.rs
//! Interpreter struct, function table, and call dispatch.

#![allow(dead_code)]

pub mod expr;
pub mod copy_value;
pub mod stmt;
pub mod pattern;
pub mod user_ops;
pub mod spawn;
pub mod display;
pub mod sync_ops;
pub mod sync_prims;
mod unique_ops;
pub mod time_prims;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::arena::AstArena;
use std::marker::PhantomData;
use std::sync::Arc;
use crate::ast::expressions::Lambda;
use crate::interpreter::executor::Executor;
use crate::interpreter::pool::{PoolShared, TaskHook};
use crate::ast::common::{Span, TierAnnotation};
use crate::error_management::errors::{OPERATOR_TRAITS, operator_method_of, operator_trait_arity};
use crate::ast::literals::IntSuffix;
use crate::ast::declarations::{FunctionDecl, MethodDecl, ParamKind, StructMember};
use crate::ast::expressions::Expr;
use crate::ast::root::{ImportKind, ImportItems, Item, Program};
use crate::ast::statements::Block;
use crate::ast::types::{Type, TypeKind};
use crate::builtins::BuiltinFn;
use crate::interpreter::env::Environment;
use crate::interpreter::value::{EvalResult, FunctionId, Signal, Value};

// ── FunctionBody ──────────────────────────────────────────────────

pub enum FunctionBody<'ast> {
    /// User-defined function with a block body.
    Ast { block: Block<'ast> },
    /// Lambda with an expression body: `fn(x) x * 2`
    /// Stored as a reference into the arena so no allocation is needed.
    ExprBody { expr: &'ast Expr<'ast> },
    /// Native Rust built-in.
    Builtin(BuiltinFn),
}

// ── FunctionDef ───────────────────────────────────────────────────

pub struct FunctionDef<'ast> {
    pub name:     Option<String>,
    /// Parameter names in declaration order.
    /// `self` / `&self` / `mut self` params are excluded — they are bound
    /// by `call_method` directly.
    pub params:   Vec<String>,
    pub body:     FunctionBody<'ast>,
    /// Environment captured at definition time (closure snapshot).
    pub closure:  Environment,
    pub tier:     TierAnnotation,
    pub is_async: bool,
}

// ── Interpreter ───────────────────────────────────────────────────

/// Tree-walking interpreter.
///
/// The `'ast` lifetime is needed because `FunctionDef` stores arena-allocated
/// `Block<'ast>` and `&'ast Expr<'ast>` references.  `Value` and `Environment`
/// are both lifetime-free, so closures and runtime values can be passed around
/// freely without the compiler tracking AST provenance through them.
/// A variant's payload shape, as far as the interpreter needs to know to
/// construct it — no element/field types, since sema has already
/// validated those; see `Interpreter::enum_table`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VariantKind {
    /// Fieldless or Discriminant — both construct `EnumPayload::None`;
    /// the interpreter doesn't track a discriminant's chosen ordinal
    /// (see MEMORY_MODEL.md's enum-section "Known gap").
    Fieldless,
    Tuple,
    Struct,
}

pub struct Interpreter<'ast> {
    pub(crate) env:          Environment,
    pub(crate) functions:    Vec<FunctionDef<'ast>>,
    /// struct_type_name → method_name → FunctionId.
    /// Static and instance methods both live here; the call site determines
    /// whether a receiver is passed.
    pub(crate) method_table: HashMap<String, HashMap<String, FunctionId>>,
    /// enum_type_name → variant_name → its payload kind. Consulted by
    /// `EnumName.Variant` construction (bare field access for
    /// fieldless/discriminant, call syntax for tuple, struct-literal
    /// syntax for struct — ENUM_RULES.md) to tell "construct an enum
    /// value" apart from an ordinary field/method lookup. Sema has
    /// already validated arity/types by the time any of these run, so
    /// construction here doesn't re-check either.
    pub(crate) enum_table:   HashMap<String, HashMap<String, VariantKind>>,
    /// struct_type_name → set of that type's `@derive`d trait names.
    /// Only `"PartialEq"` is ever inserted today (sema's already
    /// rejected anything else by the time `run_program` runs — see
    /// `TYPE-116` — so this doesn't re-validate, just re-derives the
    /// same fact sema already established, the same relationship
    /// `method_table`/`enum_table` have with their own sema passes).
    /// Consulted once, at `ExprKind::StructLit` construction, to set
    /// `Value::Struct::derives_partial_eq` — not re-checked per
    /// comparison.
    pub(crate) struct_derives: HashMap<String, HashSet<String>>,
    /// The structs declared `@copy` (D32.2, S2c): copied, not shared, when they cross into a LOW function, come back
    /// out of one, or are bound or assigned inside one.
    pub(crate) copy_structs: HashSet<String>,
    /// True while the body of a LOW function is running (D32.2, S2c).
    pub(crate) in_low: bool,
    /// struct_type_name → field names in declaration order. Built in the
    /// same pre-declare pass as `struct_derives`, from the same `s:
    /// StructDecl` walk (`StructMember::Field` members, in encounter
    /// order) — re-derives an already-available fact rather than reading
    /// back through sema's own `struct_fields` (def_id-keyed, not
    /// type-name-keyed, and not something the interpreter otherwise
    /// shares with sema). Consulted once, at `ExprKind::StructLit`
    /// construction, to set `Value::Struct::field_order` — see that
    /// field's own doc comment in `interpreter/value.rs` for why a
    /// declaration-derived order matters for `partial_cmp`/`compute_hash`
    /// and not just `HashMap`'s own (unstable, unordered) iteration.
    pub(crate) struct_field_order: HashMap<String, Rc<Vec<String>>>,
    /// Per-struct default field expressions (`(field_name, default_expr)`),
    /// evaluated in module scope each time a struct literal omits the field.
    pub(crate) struct_field_defaults: HashMap<String, Vec<(String, &'ast Expr<'ast>)>>,
    /// Becomes `true` once `module_scope` has been snapshotted after top-level init.
    pub(crate) module_scope_ready: bool,
    /// Guard against unbounded recursive struct field default evaluation.
    pub(crate) default_eval_depth: usize,
    /// The arena used to parse the program.  Kept here so interpolated-string
    /// expression holes (`$"Hello {expr}"`) can be parsed at runtime via
    /// `crate::parser::parse_expr`.
    pub(crate) _arena:       PhantomData<&'ast AstArena>,
    /// How many functions the pre-declare pass registered (the builtins, the program's
    /// functions and methods). A `Value::Function` below this number names the same
    /// function in every interpreter built from the same program; a higher one is a
    /// lambda that exists only in the interpreter that evaluated it.
    pub(crate) declared_functions: usize,
    /// The worker threads of this run, when the program spawns. A worker holds it too, so a task
    /// can spawn.
    pub(crate) pool: Option<Arc<PoolShared>>,
    pub(crate) worker_count: Option<usize>,
    /// Who runs the workers of this run. `None` means the default executor, one thread per worker.
    pub(crate) executor: Option<Arc<dyn Executor>>,
    /// True in an interpreter that runs on a worker thread. Only a worker runs a task it waits
    /// for, so that a task never runs against the statics of the thread that started the pool.
    pub(crate) is_worker: bool,
    pub(crate) task_hook: Option<TaskHook>,
    /// The program being run, to find an `async { }` block again by its place in the source.
    pub(crate) program: Option<&'ast Program<'ast>>,
    pub(crate) lambda_table: Option<HashMap<Span, &'ast Lambda<'ast>>>,
    /// Where in the source each lambda of this interpreter came from.
    pub(crate) lambda_origin: HashMap<FunctionId, Span>,
    /// The scope of the program's top-level names, as it was when `main` started.
    pub(crate) module_scope: Environment,
    /// Ambient capacity for the innermost enclosing `with pool<T>(count)
    /// { }` block, pushed/popped by `StmtKind::With`'s execution
    /// (MEMORY_MODEL.md §11). `Pool.new()` has no generic argument of
    /// its own to construct from — unlike `List.new()` etc. — so it
    /// reads capacity from here rather than from its own call args.
    pub(crate) pool_capacity_stack: Vec<usize>,
    /// The width sema gave each unsuffixed integer literal, keyed by the
    /// literal's span (`SemaContext::int_literal_types`). The interpreter
    /// has no static types, so this is how `5` in `let x: u8 = 5` becomes
    /// a `u8` value instead of a plain `int`. Empty by default, which
    /// leaves every literal a plain `int` -- exactly the behavior of a
    /// program run without sema, as the interpreter's own unit tests do.
    pub(crate) int_literal_types: HashMap<Span, IntSuffix>,
    /// Module-level `static` globals, by name. They live here and not in
    /// `env` on purpose: `call_function` replaces `env` with a clone of the
    /// function's closure for the duration of every call, so a global kept
    /// in a scope would be copied in, assigned to, and thrown away again on
    /// return. This table is the single shared store every function reads
    /// and writes. Locals still shadow a static, because `lookup` and
    /// `write_lvalue` consult `env` first.
    pub(crate) statics: HashMap<String, Value>,
    /// `type` alias name -> the struct or enum name it stands for, for the
    /// aliases whose target is a named type. A `type` alias is just another
    /// name for a type, so a struct literal, a static call, an enum variant
    /// and a struct pattern written with the alias must behave exactly as
    /// the real name does, and the values they build carry the REAL type
    /// name (never the alias). Empty for a program with no such alias.
    pub(crate) type_aliases: HashMap<String, String>,
    /// Every `type` alias and what it names, for `as`: a cast to an alias has
    /// to convert as a cast to the type behind it does.
    alias_types: HashMap<String, &'ast Type<'ast>>,
    /// Every declared trait's name. A call written `Trait.method(value)` is
    /// recognised by the first path segment being one of these.
    pub(crate) trait_names: std::collections::HashSet<String>,
    /// `(implementing type, trait)` -> method name -> function. Each trait
    /// impl's methods (and the trait's default methods it did not override)
    /// are kept here as well as in the flat `method_table`, because the flat
    /// table holds one function per name and two traits can supply the same
    /// name to one type. `Trait.method(value)` reads this table; sema has
    /// already rejected an unqualified call of an ambiguous name.
    pub(crate) trait_method_table: HashMap<(String, String), HashMap<String, FunctionId>>,
    /// Calls sema resolved through a trait bound, by callee span, with the
    /// trait's name (`SemaContext::trait_call_sites`). They dispatch through
    /// `trait_method_table`, so a trait's method runs even when the concrete
    /// type has an inherent method of the same name. Empty by default.
    pub(crate) trait_call_sites: HashMap<Span, String>,
    /// `type` alias name -> the built-in key (`ast::types::builtin_impl_key`)
    /// of an alias whose target is a primitive, a tuple or an array, so an
    /// `extend` or `impl` written for the alias registers under the key of
    /// the type it stands for.
    pub(crate) alias_builtin_keys: HashMap<String, String>,
    /// Set once a prelude trait is implemented by hand for a built-in type
    /// (`impl Hash for double`). Only then do comparisons, hashing and
    /// cloning of primitives, tuples and arrays look for a user's impl, so a
    /// program without one keeps the fast path (`user_ops`).
    pub(crate) builtin_prelude_impls: bool,
    /// Whether any `impl Display for Type` was registered. While it is `false`
    /// the runtime formats values exactly as before and does no extra work.
    pub(crate) has_user_display: bool,
    /// The operator traits the prelude declares in this program (a program
    /// that shadows `Add` with its own trait has no operator `Add`).
    pub(crate) operator_traits: HashSet<&'static str>,
    /// `(left type, operator trait, right operand's kind)` -> the impl's
    /// method, for `impl Mul<float, Vec2> for Vec2` and its siblings. A unary
    /// operator's right kind is empty. Empty for a program with no operator
    /// impl, which keeps the arithmetic fast path untouched (`user_ops`).
    pub(crate) operator_impls: HashMap<(String, &'static str, String), FunctionId>,
    /// Optional statement/call step budget (`--max-steps`). `None` leaves execution unbounded.
    pub(crate) step_limit: Option<u64>,
    /// Number of steps consumed since construction or the last `set_step_limit` call.
    pub(crate) step_count: u64,
}

impl<'ast> Interpreter<'ast> {
    pub fn new(_arena: &'ast AstArena) -> Self {
        Self::new_detached()
    }

    /// An interpreter that holds no reference to the AST arena. The arena is not used while a
    /// program runs, and a worker thread has no arena of its own to point to.
    pub fn new_detached() -> Self {
        let mut interp = Interpreter {
            env:          Environment::new(),
            functions:    Vec::new(),
            method_table: HashMap::new(),
            enum_table:   HashMap::new(),
            struct_derives: HashMap::new(),
            copy_structs: HashSet::new(),
            in_low: false,
            struct_field_order: HashMap::new(),
            struct_field_defaults: HashMap::new(),
            module_scope_ready: false,
            default_eval_depth: 0,
            _arena: PhantomData,
            declared_functions: 0,
            pool: None,
            worker_count: None,
            executor: None,
            is_worker: false,
            task_hook: None,
            program: None,
            lambda_table: None,
            lambda_origin: HashMap::new(),
            module_scope: Environment::new(),
            pool_capacity_stack: Vec::new(),
            int_literal_types: HashMap::new(),
            statics: HashMap::new(),
            type_aliases: HashMap::new(),
            alias_types: HashMap::new(),
            trait_names: std::collections::HashSet::new(),
            trait_method_table: HashMap::new(),
            trait_call_sites: HashMap::new(),
            alias_builtin_keys: HashMap::new(),
            builtin_prelude_impls: false,
            has_user_display: false,
            operator_traits: HashSet::new(),
            operator_impls: HashMap::new(),
            step_limit: None,
            step_count: 0,
        };
        interp.register_builtins();
        interp
    }

    /// Hand the interpreter the literal widths sema resolved
    /// (`SemaContext::int_literal_types`). Call this before `run_program`
    /// for any program that went through `sema::analyse`; without it a
    /// literal such as the `5` in `let x: u8 = 5` stays a plain `int` and a
    /// later `x + y` with a real `u8` panics with a type mismatch.
    pub fn set_int_literal_types(&mut self, types: HashMap<Span, IntSuffix>) {
        self.int_literal_types = types;
    }

    /// Cap interpreter execution at `limit` steps (`None` disables the cap).
    /// Resets the step counter so reused interpreters start fresh.
    pub fn set_step_limit(&mut self, limit: Option<u64>) {
        self.step_limit = limit;
        self.step_count = 0;
    }

    /// Total steps counted since creation or the last `set_step_limit` call.
    pub fn steps_executed(&self) -> u64 {
        self.step_count
    }

    pub(crate) fn tick_step(&mut self) -> Result<(), Signal> {
        let Some(limit) = self.step_limit else {
            return Ok(());
        };
        self.step_count = self.step_count.saturating_add(1);
        if self.step_count > limit {
            return Err(Signal::Panic(format!("step limit exceeded ({limit} steps)")));
        }
        Ok(())
    }

    /// Hand the interpreter the calls sema resolved through a trait
    /// (`SemaContext::trait_call_sites`). Call this before `run_program`
    /// for any program that went through `sema::analyse`. Without it a
    /// call through a trait bound runs the flat method table's entry, which
    /// is an inherent method when the type has one of that name.
    pub fn set_trait_call_sites(&mut self, sites: HashMap<Span, String>) {
        self.trait_call_sites = sites;
    }

    // ── Registration ─────────────────────────────────────────────

    fn register_builtins(&mut self) {
        for sig in crate::builtins::global::GLOBAL_BUILTINS {
            let id = self.functions.len();
            self.functions.push(FunctionDef {
                name:     Some(sig.name.to_string()),
                params:   vec![],
                body:     FunctionBody::Builtin(sig.run),
                closure:  Environment::new(),
                tier:     TierAnnotation::High,
                is_async: false,
            });
            self.env.define(sig.name, Value::Function(id));
        }
    }

    pub fn alloc_function(&mut self, def: FunctionDef<'ast>) -> FunctionId {
        let id = self.functions.len();
        self.functions.push(def);
        id
    }

    /// Register a top-level function declaration.
    /// Takes `FunctionDecl<'ast>` by value — it is `Copy` so fields
    /// (`body: Block<'ast>`, etc.) are copied off the stack while the
    /// underlying arena data they point to lives as long as `'ast`.
    pub fn register_fn(&mut self, f: FunctionDecl<'ast>) -> FunctionId {
        // enumerate() + a synthesized name for Discard, not filter_map
        // dropping it: param_names gets zipped positionally against real
        // call arguments at call sites (see e.g. line ~314 below) --
        // dropping a slot here would shift every later argument onto the
        // wrong name. `$`-prefixed: identifiers can't start with `$`
        // (Letter (Letter|Digit|_)*), so this can never collide with a
        // real binding a user could write or read.
        let params: Vec<String> = f.params.iter().enumerate()
            .filter_map(|(i, p)| match p.kind {
                ParamKind::Named { name, .. } => Some(name.to_string()),
                ParamKind::Discard { .. } => Some(format!("$discard{i}")),
                _ => None,
            })
            .collect();
        let block    = f.body;  // Block<'ast> is Copy
        let closure  = self.env.snapshot();
        let name_str = f.name.to_string();
        let tier     = f.tier;
        let is_async = f.is_async;
        self.alloc_function(FunctionDef {
            name:    Some(name_str),
            params,
            body:    FunctionBody::Ast { block },
            closure,
            tier,
            is_async,
        })
    }

    /// Register a struct method. The FunctionId is stored in `method_table`.
    pub fn register_method(&mut self, struct_name: &str, m: MethodDecl<'ast>) -> FunctionId {
        // Only Named/Discard params contribute a slot -- `self` variants
        // are handled at call sites. Same arity-preserving reasoning as
        // register_fn just above: Discard gets a synthesized `$`-prefixed
        // name (never a real, writable/readable identifier) instead of
        // being dropped, so later params don't shift onto the wrong
        // argument at call time.
        let params: Vec<String> = m.params.iter().enumerate()
            .filter_map(|(i, p)| match p.kind {
                ParamKind::Named { name, .. } => Some(name.to_string()),
                ParamKind::Discard { .. } => Some(format!("$discard{i}")),
                _ => None,
            })
            .collect();
        let block    = m.body;
        let closure  = self.env.snapshot();
        let name_str = format!("{}::{}", struct_name, m.name);
        let tier     = m.tier;
        let is_async = m.is_async;
        self.alloc_function(FunctionDef {
            name:    Some(name_str),
            params,
            body:    FunctionBody::Ast { block },
            closure,
            tier,
            is_async,
        })
    }

    /// The `extend`/inherent-`impl` twin of the `Item::Struct` arm's own
    /// method registration a few lines down in `run_program` — same
    /// The key an `extend` or `impl` block registers its methods under, and
    /// whether the target is a built-in type. A struct or an enum is its own
    /// name (an alias resolved to the real one); a primitive, a tuple or an
    /// array, written directly or through an alias, is its run-time key
    /// (`ast::types::builtin_impl_key`). `None` for anything else.
    fn impl_target_key(&self, target: &'ast Type<'ast>) -> Option<(String, bool)> {
        match target.kind {
            TypeKind::Named { path, .. } => {
                let written = path.first().copied()?;
                let canon = self.canonical_type(written);
                match self.alias_builtin_keys.get(canon) {
                    Some(key) => Some((key.clone(), true)),
                    None      => Some((canon.to_string(), false)),
                }
            }
            ref kind => crate::ast::types::builtin_impl_key(kind).map(|k| (k, true)),
        }
    }

    /// `register_method` + `method_table` insert per method, just reached
    /// from a `target_type` instead of a struct's own member list. `None`
    /// for anything that isn't a plain named path (nothing else is a
    /// sensible `extend`/`impl` target) silently registers nothing, same
    /// lenient handling sema's own `target_type_def_id` gives it.
    fn register_extend_or_impl_methods(
        &mut self,
        target_type: &'ast Type<'ast>,
        methods:     &'ast [MethodDecl<'ast>],
        top_level_fns: &mut Vec<FunctionId>,
    ) {
        // `extend P { .. }` with `type P = Point` extends `Point`; one written
        // for a primitive, a tuple or an array registers under its key.
        let Some((struct_name, _)) = self.impl_target_key(target_type) else { return; };
        for m in methods.iter().copied() {
            let id = self.register_method(&struct_name, m);
            self.method_table
                .entry(struct_name.clone())
                .or_default()
                .insert(m.name.to_string(), id);
            top_level_fns.push(id);
        }
    }

    /// `impl Trait for Type { .. }`: register the impl's methods, then the
    /// trait's default methods the impl does not override. Each goes in the
    /// per-trait table (`trait_method_table`) and, unless the type already
    /// has a method of that name, in the flat `method_table`. An inherent
    /// method registered LATER overwrites the flat entry, so an inherent
    /// method wins whichever order they were declared in, matching sema.
    fn register_trait_impl_methods(
        &mut self,
        imp:           crate::ast::declarations::ImplBlock<'ast>,
        trait_defaults: &HashMap<&'ast str, Vec<MethodDecl<'ast>>>,
        top_level_fns: &mut Vec<FunctionId>,
    ) {
        let Some(trait_name) = imp.trait_path.and_then(|p| p.last().copied()) else { return; };
        let Some((type_name, is_builtin)) = self.impl_target_key(imp.target_type) else { return; };
        if is_builtin && expr::is_prelude_trait(trait_name) {
            self.builtin_prelude_impls = true;
        }
        if trait_name == "Display" {
            self.has_user_display = true;
        }

        let defaults: &[MethodDecl<'ast>] = trait_defaults
            .get(trait_name).map(|v| v.as_slice()).unwrap_or(&[]);
        let inherited = defaults.iter().copied()
            .filter(|d| !imp.methods.iter().any(|m| m.name == d.name));

        // An impl of an operator trait is also filed by the right operand's
        // kind, because a type may have several (`Mul<float, V>` and
        // `Mul<V, V>`) and `trait_method_table` holds one per trait.
        let operator: Option<(&'static str, String)> = match self.operator_traits.get(trait_name).copied() {
            Some(op) => {
                let rhs = if operator_trait_arity(op) == 2 {
                    imp.trait_args.first().copied().and_then(|t| self.impl_target_key(t)).map(|(k, _)| k)
                } else {
                    Some(String::new())
                };
                rhs.map(|k| (op, k))
            }
            None => None,
        };

        for m in imp.methods.iter().copied().chain(inherited) {
            let id = self.register_method(&type_name, m);
            if let Some((op, rhs_key)) = &operator {
                if m.name == operator_method_of(op) {
                    self.operator_impls.insert((type_name.clone(), *op, rhs_key.clone()), id);
                }
            }
            self.trait_method_table
                .entry((type_name.clone(), trait_name.to_string()))
                .or_default()
                .insert(m.name.to_string(), id);
            self.method_table
                .entry(type_name.clone())
                .or_default()
                .entry(m.name.to_string())
                .or_insert(id);
            top_level_fns.push(id);
        }
    }

    // ── Program entry point ───────────────────────────────────────

    /// A builtin renamed by an import (`summon std.io.println as say`,
    /// `summon std.collections.List as L`): the new name reaches the builtin.
    /// A function builtin is bound in the environment under the new name; a
    /// namespace (`List`, `Math`) goes through `type_aliases`, which the
    /// static-call path already follows. Sema has accepted only paths in the
    /// std table by the time this runs.
    fn register_import_aliases(&mut self, program: &'ast Program<'ast>) {
        use crate::builtins::std_modules::{resolve_std_item, resolve_std_member};
        let mut renames: Vec<(&'ast str, &'static str)> = Vec::new();
        for import in program.imports.iter() {
            match &import.kind {
                ImportKind::Summon { path, alias: Some(local) } => {
                    if let Some(real) = resolve_std_member(path) { renames.push((local, real)); }
                }
                ImportKind::FromSummon { module_path, items } => {
                    let list: &[crate::ast::root::ImportItem<'ast>] = match items {
                        ImportItems::Single(item) => std::slice::from_ref(item),
                        ImportItems::List(list)   => list,
                    };
                    for item in list {
                        if let (Some(local), Some(real)) = (item.alias, resolve_std_item(module_path, item.name)) {
                            renames.push((local, real));
                        }
                    }
                }
                _ => {}
            }
        }
        for (local, real) in renames {
            if local == real { continue; }
            if crate::builtins::is_builtin_namespace(real) {
                self.type_aliases.insert(local.to_string(), real.to_string());
            } else if let Some(v) = self.env.get(real).cloned() {
                self.env.define(local, v);
            }
        }
    }

    /// The pre-declare pass: registers every item of the program and returns the ids of the
    /// top-level functions and methods, whose closures are filled in afterwards.
    fn register_items(&mut self, program: &'ast Program<'ast>) -> Vec<FunctionId> {
        self.register_import_aliases(program);
        // Pre-declare pass: register everything before running any body so
        // forward references and mutual recursion work.
        let mut top_level_fns: Vec<FunctionId> = Vec::new();

        // Aliases and traits first. A `type` alias must be known before an
        // `extend`/`impl` that targets it is registered, and a trait's
        // default methods must be at hand when an `impl` of it is reached,
        // whatever order the items appear in the file.
        let mut trait_defaults: HashMap<&'ast str, Vec<MethodDecl<'ast>>> = HashMap::new();
        for item in program.items.iter().copied() {
            match item {
                Item::TypeAlias(a) => {
                    self.alias_types.insert(a.name.to_string(), a.ty);
                    if let TypeKind::Named { path, .. } = a.ty.kind {
                        if let Some(target) = path.last() {
                            self.type_aliases.insert(a.name.to_string(), target.to_string());
                        }
                    } else if let Some(key) = crate::ast::types::builtin_impl_key(&a.ty.kind) {
                        self.alias_builtin_keys.insert(a.name.to_string(), key);
                    }
                }
                Item::Trait(t) => {
                    self.trait_names.insert(t.name.to_string());
                    if t.span.is_prelude() {
                        if let Some(op) = OPERATOR_TRAITS.iter().find(|o| o.0 == t.name) {
                            self.operator_traits.insert(op.0);
                        }
                    }
                    let defaults: Vec<MethodDecl<'ast>> = t.items.iter().filter_map(|it| match it {
                        crate::ast::declarations::TraitItem::DefaultMethod(m) => Some(*m),
                        _ => None,
                    }).collect();
                    trait_defaults.insert(t.name, defaults);
                }
                _ => {}
            }
        }

        for item in program.items.iter().copied() {
            match item {
                Item::Function(f) => {
                    // f: FunctionDecl<'ast> — Copy value whose fields point into 'ast arena
                    let id = self.register_fn(f);
                    self.env.define(f.name, Value::Function(id));
                    top_level_fns.push(id);
                }
                Item::TypeAlias(a) => {
                    // Only an alias whose target is a named type can be
                    // constructed or called through; `type Score = int`
                    // has nothing to canonicalize to, and is known by its
                    // built-in key instead (the pre-declare pass above).
                    if let TypeKind::Named { path, .. } = a.ty.kind {
                        if let Some(target) = path.last() {
                            self.type_aliases.insert(a.name.to_string(), target.to_string());
                        }
                    }
                }
                Item::Struct(s) => {
                    // Sema (TYPE-116) already rejected anything but
                    // `PartialEq` here -- this just re-derives the same
                    // already-validated fact, same relationship
                    // method_table/enum_table have with their own passes.
                    let derived: HashSet<String> =
                        crate::ast::common::derive_trait_names(s.attributes)
                            .into_iter()
                            .map(|name| name.to_string())
                            .collect();
                    if !derived.is_empty() {
                        self.struct_derives.insert(s.name.to_string(), derived);
                    }
                    if s.attributes.iter().any(|a| a.name == "copy") {
                        self.copy_structs.insert(s.name.to_string());
                    }
                    let field_names: Vec<String> = s.members.iter()
                        .filter_map(|m| match m {
                            StructMember::Field(f) => Some(f.name.to_string()),
                            _ => None,
                        })
                        .collect();
                    self.struct_field_order.insert(s.name.to_string(), Rc::new(field_names));
                    let field_defaults: Vec<(String, &'ast Expr<'ast>)> = s.members.iter()
                        .filter_map(|m| match m {
                            StructMember::Field(f) => f.default.map(|e| (f.name.to_string(), e)),
                            _ => None,
                        })
                        .collect();
                    if !field_defaults.is_empty() {
                        self.struct_field_defaults.insert(s.name.to_string(), field_defaults);
                    }
                    for member in s.members.iter().copied() {
                        if let StructMember::Method(m) = member {
                            let id = self.register_method(s.name, m);
                            self.method_table
                                .entry(s.name.to_string())
                                .or_default()
                                .insert(m.name.to_string(), id);
                            top_level_fns.push(id);
                        }
                    }
                }
                Item::Enum(e) => {
                    use crate::ast::declarations::EnumVariantPayload as P;
                    let variants: HashMap<String, VariantKind> = e.variants.iter()
                        .map(|v| {
                            let kind = match v.payload {
                                P::None | P::Discriminant(_) => VariantKind::Fieldless,
                                P::Tuple(_)                  => VariantKind::Tuple,
                                P::Struct(_)                 => VariantKind::Struct,
                            };
                            (v.name.to_string(), kind)
                        })
                        .collect();
                    self.enum_table.insert(e.name.to_string(), variants);
                }
                // Interpreter-side twin of sema's own
                // `register_extend_impl_methods` (`type_infer.rs`) — same
                // root cause, same fix shape: nothing here ever looked at
                // `target_type` before, so `method_table` (what
                // `receiver.method()` dispatch actually looks up, just
                // below) never got an entry for an `extend`/`impl`-block
                // method, even once sema was taught to accept the call.
                // Trait `impl`s are skipped for the same reason sema
                // skips them: traits aren't dispatched through yet.
                Item::Extend(x)                                => {
                    self.register_extend_or_impl_methods(x.target_type, x.methods, &mut top_level_fns);
                }
                Item::Impl(i) if i.trait_path.is_none() => {
                    self.register_extend_or_impl_methods(i.target_type, i.methods, &mut top_level_fns);
                }
                Item::Impl(i) => {
                    self.register_trait_impl_methods(i, &trait_defaults, &mut top_level_fns);
                }
                _ => {}
            }
        }
        top_level_fns
    }

    /// Register items, run closure backfills, evaluate `const`/`static`
    /// initializers, and snapshot module scope without calling `main`.
    pub fn prepare_program(&mut self, program: &'ast Program<'ast>) -> Result<(), String> {
        // An extern fn or extern type is for the native backend: the interpreter has no C to call, so it
        // refuses before it runs anything (docs/FFI_DESIGN.md, D20).
        let externs: Vec<&str> = program.items.iter().filter_map(|item| match item {
            Item::Function(f) if f.attributes.iter().any(|a| a.name == "extern") => Some(f.name),
            Item::Struct(s) if s.attributes.iter().any(|a| a.name == "extern") => Some(s.name),
            _ => None,
        }).collect();
        if !externs.is_empty() {
            return Err(format!(
                "this program declares extern items ({}): only `ubel build` can use them, the interpreter has no C to call",
                externs.join(", "),
            ));
        }
        let top_level_fns = self.register_items(program);
        self.declared_functions = self.functions.len();

        // Backfill every top-level fn/method's closure with a single snapshot
        // taken after the whole pre-declare pass has finished.
        let module_scope = self.env.snapshot();
        for id in top_level_fns.iter().copied() {
            self.functions[id].closure = module_scope.clone();
        }

        // Global `const` and `static` items.
        let mut pending: Vec<(&'ast str, &'ast Expr<'ast>, bool)> = program.items.iter().copied()
            .filter_map(|item| match item {
                Item::Const(c)  => Some((c.name, c.value, false)),
                Item::Static(s) => Some((s.name, s.value, true)),
                _ => None,
            })
            .collect();
        if !pending.is_empty() {
            let mut last_undefined = String::new();
            while !pending.is_empty() {
                let mut deferred: Vec<(&'ast str, &'ast Expr<'ast>, bool)> =
                    Vec::with_capacity(pending.len());
                for (name, value, is_static) in pending.iter().copied() {
                    let what = if is_static { "static" } else { "constant" };
                    match expr::eval_expr(self, value) {
                        Ok(v) if is_static => { self.statics.insert(name.to_string(), v); }
                        Ok(v)              => self.env.define(name, v),
                        Err(Signal::Panic(msg)) if msg.starts_with("undefined name '") => {
                            last_undefined = msg;
                            deferred.push((name, value, is_static));
                        }
                        Err(Signal::Panic(msg)) => {
                            return Err(format!("panic: {} (initializing {} `{}`)", msg, what, name));
                        }
                        Err(Signal::Fail(v)) => {
                            return Err(format!("unhandled fail: {} (initializing {} `{}`)", v, what, name));
                        }
                        Err(_) => {
                            return Err(format!("invalid control flow initializing {} `{}`", what, name));
                        }
                    }
                }
                if deferred.len() == pending.len() {
                    let what = if deferred[0].2 { "static" } else { "constant" };
                    return Err(format!(
                        "panic: {} (initializing {} `{}`; the constants and statics involved refer to each other or to a name that is never defined)",
                        last_undefined, what, deferred[0].0
                    ));
                }
                pending = deferred;
            }
            let module_scope = self.env.snapshot();
            for id in top_level_fns.iter().copied() {
                self.functions[id].closure = module_scope.clone();
            }
        }

        self.module_scope = self.env.snapshot();
        self.module_scope_ready = true;
        self.program = Some(program);
        Ok(())
    }

    pub fn run_program(&mut self, program: &'ast Program<'ast>) -> Result<(), String> {
        self.prepare_program(program)?;
        if Self::program_spawns(program) {
            self.run_main_with_pool(program)
        } else {
            self.run_main()
        }
    }

    /// Prepare `program` and run a single named top-level function (awaiting it
    /// if it is async, and starting the worker pool if the program spawns).
    /// Used by `ubel test` so each test runs in an isolated interpreter without
    /// ever executing `main`.
    pub fn run_entry(&mut self, program: &'ast Program<'ast>, name: &str) -> Result<(), String> {
        self.prepare_program(program)?;
        self.run_prepared_entry(program, name)
    }

    /// Run a single named top-level function on an interpreter that has already
    /// called [`Interpreter::prepare_program`]. Splitting setup from execution
    /// lets `ubel test` ensure `@test(should_panic)` never swallows a
    /// `const`/`static` initialization error or `extern` refusal.
    pub fn run_prepared_entry(
        &mut self,
        program: &'ast Program<'ast>,
        name:    &str,
    ) -> Result<(), String> {
        if Self::program_spawns(program) {
            self.run_named_with_pool(program, name)
        } else {
            self.run_named(name)
        }
    }

    /// Run a TB3 benchmark function that takes `b: Bencher` and return its
    /// measured sample durations in nanoseconds (without adaptive batching).
    pub fn run_prepared_bench(
        &mut self,
        program: &'ast Program<'ast>,
        name:    &str,
        warmup:  usize,
        iters:   usize,
    ) -> Result<Vec<u64>, String> {
        self.run_prepared_bench_with_target(program, name, warmup, iters, 0)
            .map(|report| report.samples_ns)
    }

    /// Run a TB3/TB5 benchmark function that takes `b: Bencher`, optionally
    /// sizing batches toward `target_sample_ns` when `> 0`, and return its
    /// samples, effective batch size, and declared throughput metadata.
    pub fn run_prepared_bench_with_target(
        &mut self,
        program:          &'ast Program<'ast>,
        name:             &str,
        warmup:           usize,
        iters:            usize,
        target_sample_ns: u64,
    ) -> Result<crate::interpreter::value::BenchRunReport, String> {
        let _ = program;
        let entry_val = self.env.get(name).cloned()
            .ok_or_else(|| format!("no `{name}` function found"))?;
        let Value::Function(id) = entry_val else {
            return Err(format!("`{name}` is not a function"));
        };
        let state = Rc::new(std::cell::RefCell::new(
            crate::interpreter::value::BencherState {
                warmup,
                iters,
                target_sample_ns,
                fixed_batch:       None,
                batch_size:        1,
                bytes_per_iter:    None,
                elements_per_iter: None,
                samples_ns:        Vec::new(),
                iter_called:       false,
            },
        ));
        match self.call_function(id, &[Value::Bencher(Rc::clone(&state))]) {
            Ok(_) | Err(Signal::Return(_)) => {}
            Err(Signal::Panic(msg)) => return Err(format!("panic: {}", msg)),
            Err(Signal::Fail(v))    => return Err(format!("unhandled fail: {}", v)),
            Err(Signal::Break(_))   => return Err("break outside loop".to_string()),
            Err(Signal::Continue)   => return Err("continue outside loop".to_string()),
            Err(Signal::Cancelled)  => return Err("cancelled: a cancelled task was awaited where nothing absorbs the cancellation".to_string()),
        }
        let borrowed = state.borrow();
        if !borrowed.iter_called {
            return Err(format!(
                "`{name}` did not call `b.iter(...)` or `b.iter_with_setup(...)`"
            ));
        }
        Ok(crate::interpreter::value::BenchRunReport {
            samples_ns:        borrowed.samples_ns.clone(),
            batch_size:        borrowed.batch_size.max(1),
            bytes_per_iter:    borrowed.bytes_per_iter,
            elements_per_iter: borrowed.elements_per_iter,
        })
    }

    /// Dispatch `Bencher` methods (TB3/TB5).
    pub fn bencher_method(
        &mut self,
        cell:        &Rc<std::cell::RefCell<crate::interpreter::value::BencherState>>,
        method_name: &str,
        args:        &[Value],
    ) -> EvalResult {
        use crate::interpreter::value::{choose_batch_size, per_iter_ns, MAX_BENCH_BATCH};
        match method_name {
            "bytes" => {
                if args.len() != 1 {
                    return Err(Signal::Panic(format!(
                        "Bencher.bytes() expects 1 argument, got {}",
                        args.len()
                    )));
                }
                let Value::Int(n) = args[0] else {
                    return Err(Signal::Panic(format!(
                        "Bencher.bytes() expects an int, got {}",
                        args[0].type_name()
                    )));
                };
                if n < 0 {
                    return Err(Signal::Panic(format!(
                        "Bencher.bytes() must be >= 0, got {n}"
                    )));
                }
                let mut st = cell.borrow_mut();
                if st.iter_called {
                    return Err(Signal::Panic(
                        "Bencher.bytes() must be called before iter() or iter_with_setup()".into()
                    ));
                }
                st.bytes_per_iter = Some(n as u64);
                Ok(Value::Void)
            }
            "elements" => {
                if args.len() != 1 {
                    return Err(Signal::Panic(format!(
                        "Bencher.elements() expects 1 argument, got {}",
                        args.len()
                    )));
                }
                let Value::Int(n) = args[0] else {
                    return Err(Signal::Panic(format!(
                        "Bencher.elements() expects an int, got {}",
                        args[0].type_name()
                    )));
                };
                if n < 0 {
                    return Err(Signal::Panic(format!(
                        "Bencher.elements() must be >= 0, got {n}"
                    )));
                }
                let mut st = cell.borrow_mut();
                if st.iter_called {
                    return Err(Signal::Panic(
                        "Bencher.elements() must be called before iter() or iter_with_setup()".into()
                    ));
                }
                st.elements_per_iter = Some(n as u64);
                Ok(Value::Void)
            }
            "batch_size" => {
                if args.len() != 1 {
                    return Err(Signal::Panic(format!(
                        "Bencher.batch_size() expects 1 argument, got {}",
                        args.len()
                    )));
                }
                let Value::Int(n) = args[0] else {
                    return Err(Signal::Panic(format!(
                        "Bencher.batch_size() expects an int, got {}",
                        args[0].type_name()
                    )));
                };
                if n < 1 || n > MAX_BENCH_BATCH as i64 {
                    return Err(Signal::Panic(format!(
                        "Bencher.batch_size() must be in 1..={MAX_BENCH_BATCH}, got {n}"
                    )));
                }
                let mut st = cell.borrow_mut();
                if st.iter_called {
                    return Err(Signal::Panic(
                        "Bencher.batch_size() must be called before iter() or iter_with_setup()".into()
                    ));
                }
                st.fixed_batch = Some(n as usize);
                Ok(Value::Void)
            }
            "iter" => {
                if args.len() != 1 {
                    return Err(Signal::Panic(format!(
                        "Bencher.iter() expects 1 argument, got {}",
                        args.len()
                    )));
                }
                let Value::Function(routine_id) = &args[0] else {
                    return Err(Signal::Panic(format!(
                        "Bencher.iter() expects a function, got {}",
                        args[0].type_name()
                    )));
                };
                let (warmup, iters, target_sample_ns, fixed_batch) = {
                    let mut st = cell.borrow_mut();
                    if st.iter_called {
                        return Err(Signal::Panic(
                            "Bencher.iter() or iter_with_setup() can only be called once per benchmark".into()
                        ));
                    }
                    st.iter_called = true;
                    (st.warmup, st.iters, st.target_sample_ns, st.fixed_batch)
                };
                for _ in 0..warmup {
                    match self.call_function(*routine_id, &[]) {
                        Ok(_) | Err(Signal::Return(_)) => {}
                        Err(e) => return Err(e),
                    }
                }
                let batch_size = match fixed_batch {
                    Some(b) => b,
                    None if target_sample_ns > 0 => {
                        let probe_start = std::time::Instant::now();
                        match self.call_function(*routine_id, &[]) {
                            Ok(_) | Err(Signal::Return(_)) => {}
                            Err(e) => return Err(e),
                        }
                        let probe_ns = probe_start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                        choose_batch_size(probe_ns, target_sample_ns, MAX_BENCH_BATCH)
                    }
                    None => 1,
                };
                let mut samples = Vec::with_capacity(iters);
                for _ in 0..iters {
                    let started = std::time::Instant::now();
                    for _ in 0..batch_size {
                        match self.call_function(*routine_id, &[]) {
                            Ok(_) | Err(Signal::Return(_)) => {}
                            Err(e) => return Err(e),
                        }
                    }
                    let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                    samples.push(per_iter_ns(elapsed_ns, batch_size));
                }
                let mut st = cell.borrow_mut();
                st.batch_size = batch_size;
                st.samples_ns = samples;
                Ok(Value::Void)
            }
            "iter_with_setup" => {
                if args.len() != 2 {
                    return Err(Signal::Panic(format!(
                        "Bencher.iter_with_setup() expects 2 arguments, got {}",
                        args.len()
                    )));
                }
                let Value::Function(setup_id) = &args[0] else {
                    return Err(Signal::Panic(format!(
                        "Bencher.iter_with_setup() expects a setup function as its first argument, got {}",
                        args[0].type_name()
                    )));
                };
                let Value::Function(routine_id) = &args[1] else {
                    return Err(Signal::Panic(format!(
                        "Bencher.iter_with_setup() expects a routine function as its second argument, got {}",
                        args[1].type_name()
                    )));
                };
                let (warmup, iters, target_sample_ns, fixed_batch) = {
                    let mut st = cell.borrow_mut();
                    if st.iter_called {
                        return Err(Signal::Panic(
                            "Bencher.iter() or iter_with_setup() can only be called once per benchmark".into()
                        ));
                    }
                    st.iter_called = true;
                    (st.warmup, st.iters, st.target_sample_ns, st.fixed_batch)
                };
                for _ in 0..warmup {
                    let input = match self.call_function(*setup_id, &[]) {
                        Ok(v) | Err(Signal::Return(v)) => v,
                        Err(e) => return Err(e),
                    };
                    match self.call_function(*routine_id, &[input]) {
                        Ok(_) | Err(Signal::Return(_)) => {}
                        Err(e) => return Err(e),
                    }
                }
                let batch_size = match fixed_batch {
                    Some(b) => b,
                    None if target_sample_ns > 0 => {
                        let input = match self.call_function(*setup_id, &[]) {
                            Ok(v) | Err(Signal::Return(v)) => v,
                            Err(e) => return Err(e),
                        };
                        let probe_start = std::time::Instant::now();
                        match self.call_function(*routine_id, &[input]) {
                            Ok(_) | Err(Signal::Return(_)) => {}
                            Err(e) => return Err(e),
                        }
                        let probe_ns = probe_start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                        choose_batch_size(probe_ns, target_sample_ns, MAX_BENCH_BATCH)
                    }
                    None => 1,
                };
                let mut samples = Vec::with_capacity(iters);
                if batch_size == 1 {
                    for _ in 0..iters {
                        let input = match self.call_function(*setup_id, &[]) {
                            Ok(v) | Err(Signal::Return(v)) => v,
                            Err(e) => return Err(e),
                        };
                        let started = std::time::Instant::now();
                        match self.call_function(*routine_id, &[input]) {
                            Ok(_) | Err(Signal::Return(_)) => {}
                            Err(e) => return Err(e),
                        }
                        samples.push(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
                    }
                } else {
                    for _ in 0..iters {
                        let mut inputs = Vec::with_capacity(batch_size);
                        for _ in 0..batch_size {
                            let input = match self.call_function(*setup_id, &[]) {
                                Ok(v) | Err(Signal::Return(v)) => v,
                                Err(e) => return Err(e),
                            };
                            inputs.push(input);
                        }
                        let started = std::time::Instant::now();
                        for input in inputs {
                            match self.call_function(*routine_id, &[input]) {
                                Ok(_) | Err(Signal::Return(_)) => {}
                                Err(e) => return Err(e),
                            }
                        }
                        let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                        samples.push(per_iter_ns(elapsed_ns, batch_size));
                    }
                }
                let mut st = cell.borrow_mut();
                st.batch_size = batch_size;
                st.samples_ns = samples;
                Ok(Value::Void)
            }
            _ => Err(Signal::Panic(format!("no method `{method_name}` on Bencher"))),
        }
    }

    /// Call `main` (awaiting it if it is async) and report how it ended.
    pub(super) fn run_main(&mut self) -> Result<(), String> {
        self.run_named("main")
    }

    /// Call a top-level zero-arg function by `name` (awaiting it if it is async)
    /// and report how it ended.
    pub(super) fn run_named(&mut self, name: &str) -> Result<(), String> {
        let entry_val = self.env.get(name).cloned()
            .ok_or_else(|| format!("no `{name}` function found"))?;

        match entry_val {
            // An async entry is run to completion here: nothing else could drive it.
            Value::Function(id) => match self.call_function(id, &[]).and_then(|v| match v {
                Value::Task(_) => self.await_task(v),
                other          => Ok(other),
            }) {
                Ok(_) | Err(Signal::Return(_)) => Ok(()),
                Err(Signal::Panic(msg)) => Err(format!("panic: {}", msg)),
                Err(Signal::Fail(v))    => Err(format!("unhandled fail: {}", v)),
                Err(Signal::Break(_))   => Err("break outside loop".to_string()),
                Err(Signal::Continue)   => Err("continue outside loop".to_string()),
                Err(Signal::Cancelled)  => Err("cancelled: a cancelled task was awaited where nothing absorbs the cancellation".to_string()),
            },
            _ => Err(format!("`{name}` is not a function")),
        }
    }

    // ── Call dispatch ─────────────────────────────────────────────

    /// Call a function by FunctionId with already-evaluated arguments.
    ///
    /// Uses a local enum to carry extracted body data so the immutable borrow
    /// on `self.functions` is fully released before any mutation of `self.env`.
    pub fn call_function(&mut self, id: FunctionId, args: &[Value]) -> EvalResult {
        self.tick_step()?;
        // An async function does nothing when called: it builds a cold task, and
        // `await` runs it.
        if self.functions[id].is_async {
            return Ok(self.cold_task(id, None, args));
        }
        self.run_function(id, args)
    }

    /// A cold task for `func` called with `args` (and `receiver`, for a method).
    pub(crate) fn cold_task(&mut self, func: FunctionId, receiver: Option<Value>, args: &[Value]) -> Value {
        Value::Task(std::rc::Rc::new(std::cell::RefCell::new(
            crate::interpreter::value::TaskState::Cold { func, receiver, args: args.to_vec() },
        )))
    }

    /// Run a task to completion from the awaiting task, and mark it awaited. A task is
    /// awaited at most once; there are no threads yet, so it runs where it is awaited.
    pub fn await_task(&mut self, task: Value) -> EvalResult {
        let Value::Task(cell) = task else {
            return Err(Signal::Panic(format!(
                "`await` needs a task, found {}", task.type_name())));
        };
        // A cancelled task stops at its next `await` (AS6), before it starts or waits for anything.
        if crate::interpreter::cancel::current_is_cancelled() {
            return Err(Signal::Cancelled);
        }
        let state = std::mem::replace(&mut *cell.borrow_mut(), crate::interpreter::value::TaskState::Awaited);
        match state {
            crate::interpreter::value::TaskState::Cold { func, receiver: Some(r), args } => self.run_method(func, r, &args),
            crate::interpreter::value::TaskState::Cold { func, receiver: None, args }    => self.run_function(func, &args),
            crate::interpreter::value::TaskState::Spawned(slot) => self.join_slot(slot.into_slot()),
            crate::interpreter::value::TaskState::Lock { lock, within } => self.await_lock(lock, within),
            crate::interpreter::value::TaskState::Captured(inner) => match self.await_task(*inner) {
                Err(Signal::Panic(msg)) => Err(Signal::Fail(Value::str_from(msg))),
                other => other,
            },
            crate::interpreter::value::TaskState::Awaited => Err(Signal::Panic(
                "a task can be awaited only once, and this one already was".to_string())),
        }
    }

    /// Run a function body now. `call_function` is the same for a plain function; for an
    /// async one it builds a task instead, and `await_task` comes here.
    pub fn run_function(&mut self, id: FunctionId, args: &[Value]) -> EvalResult {
        // Phase 1: extract body data — immutable borrow on self.functions.
        enum BodyData<'a> {
            Builtin(BuiltinFn),
            Block(Block<'a>),
            Expr(&'a Expr<'a>),
        }

        let display_builtin = matches!(
            self.functions[id].name.as_deref(),
            Some("println" | "print" | "log" | "to_string" | "assert" | "panic")
        );
        let (body, param_names, closure, tier) = {
            let def = &self.functions[id];
            let body = match &def.body {
                FunctionBody::Builtin(f)        => BodyData::Builtin(*f),
                FunctionBody::Ast { block }     => BodyData::Block(*block),
                FunctionBody::ExprBody { expr } => BodyData::Expr(expr),
            };
            (body, def.params.clone(), def.closure.clone(), def.tier)
        }; // ← immutable borrow released here

        // Phase 2: run the body — may mutate self freely.
        match body {
            BodyData::Builtin(f) => {
                // A value with a user-written `Display` is turned into its text
                // before the output builtins see it (traits slice S5a).
                if self.has_user_display && display_builtin {
                    let shown = self.display_args(args)?;
                    f(&shown)
                } else {
                    f(args)
                }
            }

            BodyData::Block(block) => {
                let caller_env = std::mem::replace(&mut self.env, closure);
                self.env.push();
                let into_low = tier == TierAnnotation::Low;
                for (name, val) in param_names.iter().zip(args.iter()) {
                    // D32.2 (S2c): a `@copy` struct passed into a LOW function is copied, so the callee cannot
                    // change the caller's value; any other value is shared as before.
                    let val = if into_low { self.copy_if_copy_struct(val) } else { val.clone() };
                    self.env.define(name, val);
                }
                let outer_low = std::mem::replace(&mut self.in_low, into_low);
                let result = stmt::eval_block(self, &block);
                self.in_low = outer_low;
                self.env = caller_env;
                match result {
                    Ok(v) | Err(Signal::Return(v)) => Ok(if into_low { self.copy_if_copy_struct(&v) } else { v }),
                    Err(other)                     => Err(other),
                }
            }

            BodyData::Expr(e) => {
                let caller_env = std::mem::replace(&mut self.env, closure);
                self.env.push();
                let into_low = tier == TierAnnotation::Low;
                for (name, val) in param_names.iter().zip(args.iter()) {
                    // D32.2 (S2c): a `@copy` struct passed into a LOW function is copied, so the callee cannot
                    // change the caller's value; any other value is shared as before.
                    let val = if into_low { self.copy_if_copy_struct(val) } else { val.clone() };
                    self.env.define(name, val);
                }
                let outer_low = std::mem::replace(&mut self.in_low, into_low);
                let result = expr::eval_expr(self, e);
                self.in_low = outer_low;
                self.env = caller_env;
                match result {
                    Ok(v) | Err(Signal::Return(v)) => Ok(if into_low { self.copy_if_copy_struct(&v) } else { v }),
                    Err(other)                     => Err(other),
                }
            }
        }
    }

    /// Call a struct method with an explicit `self` receiver.
    pub fn call_method(
        &mut self,
        id:       FunctionId,
        receiver: Value,
        args:     &[Value],
    ) -> EvalResult {
        if self.functions[id].is_async {
            return Ok(self.cold_task(id, Some(receiver), args));
        }
        self.run_method(id, receiver, args)
    }

    /// Run a method body now (see `run_function`).
    pub fn run_method(
        &mut self,
        id:       FunctionId,
        receiver: Value,
        args:     &[Value],
    ) -> EvalResult {
        enum BodyData<'a> {
            Builtin(BuiltinFn),
            Block(Block<'a>),
            Expr(&'a Expr<'a>),
        }

        let (body, param_names, closure) = {
            let def = &self.functions[id];
            let body = match &def.body {
                FunctionBody::Builtin(f)        => BodyData::Builtin(*f),
                FunctionBody::Ast { block }     => BodyData::Block(*block),
                FunctionBody::ExprBody { expr } => BodyData::Expr(expr),
            };
            (body, def.params.clone(), def.closure.clone())
        };

        match body {
            BodyData::Builtin(f) => {
                let mut all = vec![receiver];
                all.extend_from_slice(args);
                f(&all)
            }
            BodyData::Block(block) => {
                let caller_env = std::mem::replace(&mut self.env, closure);
                self.env.push();
                self.env.define("self", receiver);
                for (name, val) in param_names.iter().zip(args.iter()) {
                    self.env.define(name, val.clone());
                }
                let result = stmt::eval_block(self, &block);
                self.env = caller_env;
                match result {
                    Ok(v) | Err(Signal::Return(v)) => Ok(v),
                    Err(other)                     => Err(other),
                }
            }
            BodyData::Expr(e) => {
                let caller_env = std::mem::replace(&mut self.env, closure);
                self.env.push();
                self.env.define("self", receiver);
                for (name, val) in param_names.iter().zip(args.iter()) {
                    self.env.define(name, val.clone());
                }
                let result = expr::eval_expr(self, e);
                self.env = caller_env;
                match result {
                    Ok(v) | Err(Signal::Return(v)) => Ok(v),
                    Err(other)                     => Err(other),
                }
            }
        }
    }

    /// `ty` with `type` aliases followed, so that a cast sees the type it
    /// converts to. The hop limit guards the same case as `canonical_type`'s.
    pub(crate) fn cast_target(&self, mut ty: &'ast Type<'ast>) -> &'ast Type<'ast> {
        for _ in 0..64 {
            let TypeKind::Named { path: [name], .. } = ty.kind else { break };
            let Some(next) = self.alias_types.get(*name) else { break };
            ty = next;
        }
        ty
    }

    /// The real type name behind `name`: follows `type` aliases to a
    /// struct or enum, and returns `name` itself when it is not an alias.
    /// The hop limit is only a guard for the interpreter's own unit tests,
    /// which run without sema (sema rejects an alias cycle).
    pub(crate) fn canonical_type<'a>(&'a self, name: &'a str) -> &'a str {
        if self.type_aliases.is_empty() { return name; }
        let mut cur = name;
        for _ in 0..64 {
            match self.type_aliases.get(cur) {
                Some(next) => cur = next.as_str(),
                None       => break,
            }
        }
        cur
    }

    /// Whether comparing, hashing or cloning this value could involve a
    /// user's impl: always for a struct, an enum, a tuple or an ownership
    /// wrapper, and for the other built-in values only once a prelude trait
    /// has been implemented by hand for a built-in type.
    #[inline]
    pub(crate) fn may_have_user_ops(&self, v: &Value) -> bool {
        user_ops::may_have_user_ops(v)
            || (self.builtin_prelude_impls && v.impl_key().is_some())
    }

    pub(super) fn eval_assert_eq(&mut self, args: &[Value], negated: bool) -> EvalResult {
        let name = if negated { "assert.ne" } else { "assert.eq" };
        if args.len() < 2 {
            return Err(Signal::Panic(format!("{name}() needs at least 2 arguments")));
        }
        let equal = self.values_equal(&args[0], &args[1])?;
        if equal != negated {
            return Ok(Value::Void);
        }
        let left = self.display_value(&args[0])?.to_string();
        let right = self.display_value(&args[1])?.to_string();
        let msg = match args.get(2) {
            Some(m) => Some(self.display_value(m)?),
            None    => None,
        };
        Err(Signal::Panic(crate::builtins::global::testing::format_eq_failure(
            msg.as_ref(),
            &left,
            &right,
            negated,
        )))
    }

    pub(super) fn eval_assert_contains(&mut self, args: &[Value]) -> EvalResult {
        if args.len() < 2 {
            return Err(Signal::Panic("assert.contains() needs at least 2 arguments".into()));
        }
        let haystack = &args[0];
        let needle = &args[1];
        let found = match haystack {
            Value::Str(s) => match needle {
                Value::Str(sub) => s.contains(sub.as_str()),
                Value::Char(ch) => s.contains(*ch),
                other => {
                    return Err(Signal::Panic(format!(
                        "assert.contains() on string expects string or char needle, got {}",
                        other.type_name()
                    )));
                }
            },
            Value::List(list) => {
                let items: Vec<Value> = list.borrow().clone();
                let mut ok = false;
                for item in &items {
                    if self.values_equal(item, needle)? {
                        ok = true;
                        break;
                    }
                }
                ok
            }
            Value::InlineList(list) => {
                let items: Vec<Value> = list.borrow().items.clone();
                let mut ok = false;
                for item in &items {
                    if self.values_equal(item, needle)? {
                        ok = true;
                        break;
                    }
                }
                ok
            }
            Value::Queue(queue) => {
                let items: Vec<Value> = queue.borrow().iter().cloned().collect();
                let mut ok = false;
                for item in &items {
                    if self.values_equal(item, needle)? {
                        ok = true;
                        break;
                    }
                }
                ok
            }
            Value::Stack(stack) => {
                let items: Vec<Value> = stack.borrow().clone();
                let mut ok = false;
                for item in &items {
                    if self.values_equal(item, needle)? {
                        ok = true;
                        break;
                    }
                }
                ok
            }
            Value::Dict(dict) => {
                let keys: Vec<Value> = dict.borrow().iter().map(|(k, _)| k.clone()).collect();
                let mut ok = false;
                for key in &keys {
                    if self.values_equal(key, needle)? {
                        ok = true;
                        break;
                    }
                }
                ok
            }
            other => {
                return Err(Signal::Panic(format!(
                    "assert.contains() not supported on {}",
                    other.type_name()
                )));
            }
        };
        if found {
            return Ok(Value::Void);
        }
        let h_text = self.display_value(haystack)?.to_string();
        let n_text = self.display_value(needle)?.to_string();
        let msg = match args.get(2) {
            Some(m) => Some(self.display_value(m)?),
            None    => None,
        };
        Err(Signal::Panic(crate::builtins::global::testing::format_contains_failure(
            msg.as_ref(),
            &h_text,
            &n_text,
        )))
    }

    pub fn lookup(&self, name: &str) -> EvalResult {
        self.env.get(name)
            .or_else(|| self.statics.get(name))
            .cloned()
            .ok_or_else(|| Signal::Panic(format!("undefined name '{}'", name)))
    }
    }
