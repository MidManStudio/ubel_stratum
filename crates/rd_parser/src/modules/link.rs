//! Turns the modules of a program into one list of items with module
//! qualified names (`game.physics::Body`), so that sema and everything after
//! it see a single program.
//!
//! Each module has its own scope: its items and what it summons. Every name
//! that refers to one of those is rewritten; locals, generic parameters and
//! builtins are left as written. Spans are never changed, so the tables sema
//! keys by span still work.

use std::collections::{HashMap, HashSet};

use ubel_stratum::{
    ast::{
        arena::AstArena,
        common::{GenericParam, TraitBound, Visibility},
        declarations::*,
        expressions::*,
        literals::{InterpolationPart, Literal},
        patterns::*,
        root::{ImportItem, ImportItems, ImportKind, Item, Program},
        statements::*,
        types::{FunctionType, Type, TypeKind},
    },
    builtins::{self, std_modules},
    error_management::{errors::NameError, ErrorManager},
    lexer::Span,
};

/// What a name in a module's scope stands for.
#[derive(Clone, Copy)]
enum Target<'ast> {
    /// An item, under its qualified name.
    Item(&'ast str),
    /// A summoned module.
    Module(usize),
    /// A builtin summoned under another name.
    Builtin(&'ast str),
}

/// An import before re-exports are followed.
#[derive(Clone, Copy)]
enum Raw<'ast> {
    Module(usize),
    Member { module: usize, name: &'ast str },
    Builtin(&'ast str),
}

struct Own<'ast> {
    qualified: &'ast str,
    public:    bool,
    span:      Span,
}

#[derive(Clone, Copy)]
struct Binding<'ast> {
    raw:    Raw<'ast>,
    public: bool,
    span:   Span,
}

/// The qualified names each module has in scope: its own items and what it
/// summons by name.
pub(crate) type Scopes<'ast> = HashMap<String, HashSet<&'ast str>>;

/// One parsed module. `included` is false for a file that was only read to
/// see whether a dotted path is ambiguous.
pub(crate) struct Unit<'ast> {
    pub name:     String,
    pub program:  Program<'ast>,
    pub included: bool,
}

struct Scope<'ast> {
    own:     HashMap<&'ast str, Own<'ast>>,
    imports: HashMap<&'ast str, Binding<'ast>>,
}

enum Export<'ast> {
    Found(Target<'ast>),
    Private(Span),
    Missing,
}

const NO_SPAN: Span = Span { start: 0, end: 0, line: 0, column: 0 };

fn item_info<'ast>(item: &Item<'ast>) -> Option<(&'ast str, Visibility, Span)> {
    Some(match item {
        Item::Function(f) => (f.name, f.visibility, f.span),
        Item::Struct(s) => (s.name, s.visibility, s.span),
        Item::Enum(e) => (e.name, e.visibility, e.span),
        Item::Trait(t) => (t.name, t.visibility, t.span),
        Item::Const(c) => (c.name, c.visibility, c.span),
        Item::Static(s) => (s.name, s.visibility, s.span),
        Item::TypeAlias(a) => (a.name, a.visibility, a.span),
        Item::Impl(_) | Item::Extend(_) => return None,
    })
}

/// Names that need no `summon`, which an import therefore may not take.
fn is_builtin_name(name: &str) -> bool {
    builtins::global::GLOBAL_BUILTINS.iter().any(|b| b.name == name)
        || builtins::BUILTIN_NAMESPACES.contains(&name)
        || std_modules::STD_MODULES.iter().any(|(_, members)| members.contains(&name))
        || crate::prelude::NAMES.contains(&name)
}

pub(crate) struct Linker<'ast> {
    arena:  &'ast AstArena,
    units:  Vec<Unit<'ast>>,
    scopes: Vec<Scope<'ast>>,
    by_name: HashMap<String, usize>,
}

impl<'ast> Linker<'ast> {
    /// `units[0]` is the entry module.
    pub(crate) fn new(arena: &'ast AstArena, units: Vec<Unit<'ast>>) -> Self {
        let by_name = units.iter().enumerate().map(|(i, u)| (u.name.clone(), i)).collect();
        let scopes = units
            .iter()
            .enumerate()
            .map(|(i, unit)| {
                let mut own = HashMap::new();
                for item in unit.program.items {
                    let Some((name, visibility, span)) = item_info(item) else { continue };
                    // `main` of the entry module is what the runtime starts.
                    let qualified = if i == 0 && name == "main" {
                        name
                    } else {
                        arena.alloc_str(&format!("{}::{}", unit.name, name))
                    };
                    own.entry(name).or_insert(Own { qualified, public: visibility == Visibility::Public, span });
                }
                Scope { own, imports: HashMap::new() }
            })
            .collect();
        Linker { arena, units, scopes, by_name }
    }

    /// Resolve every import and rewrite every module. Modules come out in
    /// name order, which fixes the order independent initializers run in.
    pub(crate) fn link(mut self, errors: &mut ErrorManager) -> (Vec<Item<'ast>>, Scopes<'ast>) {
        let mut order: Vec<usize> = (0..self.units.len()).filter(|&i| self.units[i].included).collect();
        order.sort_by(|&a, &b| self.units[a].name.cmp(&self.units[b].name));
        for &i in &order {
            self.bind_imports(i, errors);
        }
        let mut items = Vec::new();
        let mut scopes = Scopes::new();
        for &i in &order {
            let targets = self.targets(i, errors);
            let in_scope = targets.values().filter_map(|t| match t {
                Target::Item(qualified) => Some(*qualified),
                _ => None,
            });
            scopes.insert(self.units[i].name.clone(), in_scope.collect());
            let mut rewriter = Rewriter {
                linker: &self,
                targets,
                locals: Vec::new(),
                types: Vec::new(),
                errors: &mut *errors,
            };
            for item in self.units[i].program.items {
                items.push(rewriter.item(item));
            }
        }
        (items, scopes)
    }

    // ── Imports ──────────────────────────────────────────────────────────────

    fn bind_imports(&mut self, at: usize, errors: &mut ErrorManager) {
        let imports = self.units[at].program.imports;
        for import in imports {
            let public = import.visibility == Visibility::Public;
            match import.kind {
                ImportKind::Summon { path, alias } => {
                    let Some(&real) = path.last() else { continue };
                    let local = alias.unwrap_or(real);
                    if path[0] == std_modules::STD_ROOT {
                        match std_modules::resolve_std_member(path) {
                            Some(builtin) => {
                                self.bind(at, local, Raw::Builtin(builtin), public, import.span, errors)
                            }
                            None => errors.add_name_error(NameError::UnresolvedImport {
                                path: path.join("."),
                                span: import.span,
                            }),
                        }
                        continue;
                    }
                    let full = path.join(".");
                    let module = self.by_name.get(&full).copied();
                    let parent = self.by_name.get(&path[..path.len() - 1].join(".")).copied();
                    let member = parent.filter(|&p| self.scopes[p].own.contains_key(real));
                    let raw = match (module, parent) {
                        (Some(_), _) if member.is_some() => {
                            errors.add_name_error(NameError::AmbiguousImport {
                                parent: path[..path.len() - 1].join("."),
                                item: real.to_string(),
                                path: full,
                                span: import.span,
                            });
                            continue;
                        }
                        (Some(m), _) => Raw::Module(m),
                        (None, Some(p)) => Raw::Member { module: p, name: real },
                        (None, None) => {
                            errors.add_name_error(NameError::UnresolvedImport { path: full, span: import.span });
                            continue;
                        }
                    };
                    self.bind(at, local, raw, public, import.span, errors);
                }
                ImportKind::FromSummon { module_path, items } => {
                    let names: &[ImportItem<'ast>] = match &items {
                        ImportItems::Single(item) => std::slice::from_ref(item),
                        ImportItems::List(list) => list,
                    };
                    let is_std = module_path.first() == Some(&std_modules::STD_ROOT);
                    let module = self.by_name.get(&module_path.join(".")).copied();
                    let known = if is_std {
                        std_modules::std_module_members(module_path).is_some()
                    } else {
                        module.is_some()
                    };
                    if !known {
                        errors.add_name_error(NameError::UnresolvedImport {
                            path: module_path.join("."),
                            span: import.span,
                        });
                        continue;
                    }
                    for item in names {
                        let raw = match module {
                            Some(m) if !is_std => Raw::Member { module: m, name: item.name },
                            _ => match std_modules::resolve_std_item(module_path, item.name) {
                                Some(builtin) => Raw::Builtin(builtin),
                                None => {
                                    errors.add_name_error(NameError::UnresolvedImport {
                                        path: format!("{}.{}", module_path.join("."), item.name),
                                        span: item.span,
                                    });
                                    continue;
                                }
                            },
                        };
                        self.bind(at, item.local_name(), raw, public, item.span, errors);
                    }
                }
            }
        }
    }

    /// One local name. It may not repeat an item or another import of the
    /// module, nor take the name of a builtin (a builtin summoned under its
    /// own name is fine).
    fn bind(
        &mut self,
        at:     usize,
        local:  &'ast str,
        raw:    Raw<'ast>,
        public: bool,
        span:   Span,
        errors: &mut ErrorManager,
    ) {
        let scope = &mut self.scopes[at];
        let own_name_of_builtin = matches!(raw, Raw::Builtin(b) if b == local);
        let first = if let Some(own) = scope.own.get(local) {
            Some(own.span)
        } else if let Some(other) = scope.imports.get(local) {
            Some(other.span)
        } else if !own_name_of_builtin && is_builtin_name(local) {
            Some(NO_SPAN)
        } else {
            None
        };
        match first {
            Some(first_defined) => errors.add_name_error(NameError::DuplicateDefinition {
                name: local.to_string(),
                first_defined,
                redefined_at: span,
            }),
            None => {
                scope.imports.insert(local, Binding { raw, public, span });
            }
        }
    }

    /// The first module, by name, that declares an item called `name`.
    fn declarer(&self, name: &str) -> Option<&str> {
        self.units
            .iter()
            .zip(&self.scopes)
            .filter(|(unit, scope)| unit.included && scope.own.contains_key(name))
            .map(|(unit, _)| unit.name.as_str())
            .min()
    }

    /// What `module.name` gives another module, following `pub summon`.
    fn export(&self, module: usize, name: &str, seen: &mut HashSet<(usize, String)>) -> Export<'ast> {
        let scope = &self.scopes[module];
        if let Some(own) = scope.own.get(name) {
            return if own.public { Export::Found(Target::Item(own.qualified)) } else { Export::Private(own.span) };
        }
        let Some(binding) = scope.imports.get(name) else { return Export::Missing };
        if !binding.public {
            return Export::Private(binding.span);
        }
        match binding.raw {
            Raw::Module(m) => Export::Found(Target::Module(m)),
            Raw::Builtin(b) => Export::Found(Target::Builtin(b)),
            Raw::Member { module: m, name: n } => {
                if seen.insert((m, n.to_string())) {
                    self.export(m, n, seen)
                } else {
                    Export::Missing
                }
            }
        }
    }

    /// `export`, reporting a private or missing member at `span`.
    fn member(&self, module: usize, name: &str, span: Span, errors: &mut ErrorManager) -> Option<Target<'ast>> {
        let owner = &self.units[module].name;
        match self.export(module, name, &mut HashSet::new()) {
            Export::Found(target) => Some(target),
            Export::Private(declared_at) => {
                errors.add_name_error(NameError::PrivateItem {
                    name: name.to_string(),
                    module: owner.clone(),
                    span,
                    declared_at,
                });
                None
            }
            Export::Missing => {
                errors.add_name_error(NameError::UnresolvedPathSegment {
                    full_path: format!("{}.{}", owner, name),
                    unresolved_at: name.to_string(),
                    resolved_so_far: owner.clone(),
                    span,
                });
                None
            }
        }
    }

    /// The scope of one module, ready for rewriting.
    fn targets(&self, at: usize, errors: &mut ErrorManager) -> HashMap<&'ast str, Target<'ast>> {
        let scope = &self.scopes[at];
        let mut targets: HashMap<&'ast str, Target<'ast>> =
            scope.own.iter().map(|(n, o)| (*n, Target::Item(o.qualified))).collect();
        let mut imports: Vec<(&&'ast str, &Binding<'ast>)> = scope.imports.iter().collect();
        imports.sort_by_key(|(_, b)| b.span.start);
        for (&local, binding) in imports {
            let target = match binding.raw {
                Raw::Module(m) => Some(Target::Module(m)),
                Raw::Builtin(b) => Some(Target::Builtin(b)),
                Raw::Member { module, name } => self.member(module, name, binding.span, errors),
            };
            if let Some(target) = target {
                targets.insert(local, target);
            }
        }
        targets
    }
}

/// Rewrites one module's items.
struct Rewriter<'a, 'ast> {
    linker:  &'a Linker<'ast>,
    targets: HashMap<&'ast str, Target<'ast>>,
    /// Value names bound so far, innermost last.
    locals:  Vec<&'ast str>,
    /// Generic parameters and associated types in scope. They hide items in
    /// both type and value positions.
    types:   Vec<&'ast str>,
    errors:  &'a mut ErrorManager,
}

impl<'a, 'ast> Rewriter<'a, 'ast> {
    fn arena(&self) -> &'ast AstArena {
        self.linker.arena
    }

    // ── Names ────────────────────────────────────────────────────────────────

    fn hidden(&self, name: &str) -> bool {
        self.locals.iter().chain(self.types.iter()).any(|n| *n == name)
    }

    fn not_an_item(&mut self, name: &str, span: Span) {
        self.errors.add_name_error(NameError::ModuleNotAnItem { name: name.to_string(), span });
    }

    fn value_name(&mut self, name: &'ast str, span: Span) -> &'ast str {
        if self.hidden(name) {
            return name;
        }
        match self.targets.get(name) {
            Some(Target::Item(q)) => q,
            Some(Target::Builtin(b)) => b,
            Some(Target::Module(_)) => {
                self.not_an_item(name, span);
                name
            }
            None => name,
        }
    }

    /// `Token`, `lexer.Token`, `Color.Red`, `lexer.Color.Red`. A path may go
    /// through re-exported modules: `facade.lexer.Token`.
    fn path(&mut self, path: &'ast [&'ast str], span: Span) -> &'ast [&'ast str] {
        let Some(&head) = path.first() else { return path };
        if self.types.contains(&head) {
            return path;
        }
        let mut target = self.targets.get(head).copied();
        if target.is_none() {
            self.not_summoned(head, span);
            return path;
        }
        let mut used = 1;
        while let Some(Target::Module(m)) = target {
            let Some(&next) = path.get(used) else {
                self.not_an_item(path[used - 1], span);
                return path;
            };
            target = self.linker.member(m, next, span, self.errors);
            used += 1;
        }
        let first = match target {
            Some(Target::Item(q)) => q,
            Some(Target::Builtin(b)) => b,
            _ => return path,
        };
        let mut out = vec![first];
        out.extend_from_slice(&path[used..]);
        self.arena().alloc_slice_copy(&out)
    }

    /// The module an expression names (`lexer`, `facade.lexer`), if it does.
    /// Reports nothing: what is wrong with it is reported where it is used.
    fn module_of(&self, e: &Expr<'ast>) -> Option<usize> {
        match e.kind {
            ExprKind::Ident(head) if !self.hidden(head) => match self.targets.get(head) {
                Some(Target::Module(m)) => Some(*m),
                _ => None,
            },
            ExprKind::Field { target, field } => {
                let outer = self.module_of(target)?;
                match self.linker.export(outer, field, &mut HashSet::new()) {
                    Export::Found(Target::Module(m)) => Some(m),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A type, trait or enum name that is not in scope but is another module's
    /// item. Sema accepts an unknown type name silently, so without this an
    /// item would be usable without summoning it.
    fn not_summoned(&mut self, name: &str, span: Span) {
        if is_builtin_name(name) {
            return;
        }
        if let Some(module) = self.linker.declarer(name) {
            self.errors.add_name_error(NameError::UndefinedName {
                name: name.to_string(),
                span,
                did_you_mean: Some(format!("{}.{}", module, name)),
            });
        }
    }

    fn type_name(&mut self, name: &'ast str, span: Span) -> &'ast str {
        let one = self.arena().alloc_slice_copy(&[name]);
        self.path(one, span)[0]
    }

    // ── Types ────────────────────────────────────────────────────────────────

    fn ty(&mut self, ty: &'ast Type<'ast>) -> &'ast Type<'ast> {
        let kind = match ty.kind {
            TypeKind::List(t) => TypeKind::List(t.map(|t| self.ty(t))),
            TypeKind::Set(t) => TypeKind::Set(t.map(|t| self.ty(t))),
            TypeKind::Queue(t) => TypeKind::Queue(t.map(|t| self.ty(t))),
            TypeKind::Stack(t) => TypeKind::Stack(t.map(|t| self.ty(t))),
            TypeKind::InlineList(t) => TypeKind::InlineList(t.map(|t| self.ty(t))),
            TypeKind::Dictionary(kv) => TypeKind::Dictionary(kv.map(|(k, v)| (self.ty(k), self.ty(v)))),
            TypeKind::Named { path, args } => {
                let args = self.tys(args);
                match self.renamed_collection(path, args) {
                    Some(kind) => kind,
                    None => TypeKind::Named { path: self.path(path, ty.span), args },
                }
            }
            TypeKind::Dyn { name, args } => {
                TypeKind::Dyn { name: self.type_name(name, ty.span), args: self.tys(args) }
            }
            TypeKind::Tuple(types) => TypeKind::Tuple(self.tys(types)),
            TypeKind::Array { len, elem } => TypeKind::Array { len, elem: self.ty(elem) },
            TypeKind::Slice(t) => TypeKind::Slice(self.ty(t)),
            TypeKind::Fallible(t) => TypeKind::Fallible(self.ty(t)),
            TypeKind::Task(t) => TypeKind::Task(t.map(|t| self.ty(t))),
            TypeKind::Optional(t) => TypeKind::Optional(self.ty(t)),
            TypeKind::Reference { mutable, lifetime, inner } => {
                TypeKind::Reference { mutable, lifetime, inner: self.ty(inner) }
            }
            TypeKind::Function(f) => TypeKind::Function(FunctionType {
                params: self.tys(f.params),
                return_type: f.return_type.map(|t| self.ty(t)),
                is_fallible: f.is_fallible,
            }),
            TypeKind::Int | TypeKind::Uint | TypeKind::Long | TypeKind::Ulong | TypeKind::Short
            | TypeKind::Ushort | TypeKind::Byte | TypeKind::Ubyte | TypeKind::Float | TypeKind::Double
            | TypeKind::Bool | TypeKind::Char | TypeKind::Str | TypeKind::Void | TypeKind::I8
            | TypeKind::I16 | TypeKind::I32 | TypeKind::I64 | TypeKind::U8 | TypeKind::U16
            | TypeKind::U32 | TypeKind::U64 | TypeKind::F32 | TypeKind::F64 | TypeKind::Isize
            | TypeKind::Usize | TypeKind::Infer => return ty,
        };
        self.arena().alloc(Type { kind, span: ty.span })
    }

    /// `Items<T>` after `summon std.collections.List as Items`. A collection
    /// is its own kind of type, not a name, so it is written as the parser
    /// writes `List<T>`. With the wrong number of arguments it stays a name,
    /// in full, for sema to report.
    fn renamed_collection(
        &self,
        path: &[&str],
        args: &'ast [&'ast Type<'ast>],
    ) -> Option<TypeKind<'ast>> {
        let [name] = path else { return None };
        if self.types.contains(name) {
            return None;
        }
        let Some(Target::Builtin(real)) = self.targets.get(name).copied() else { return None };
        let one = args.first().copied();
        Some(match (real, args.len()) {
            ("List", 0 | 1) => TypeKind::List(one),
            ("Set", 0 | 1) => TypeKind::Set(one),
            ("Queue", 0 | 1) => TypeKind::Queue(one),
            ("Stack", 0 | 1) => TypeKind::Stack(one),
            ("InlineList", 0 | 1) => TypeKind::InlineList(one),
            ("Dictionary", 0) => TypeKind::Dictionary(None),
            ("Dictionary", 2) => TypeKind::Dictionary(Some((args[0], args[1]))),
            ("List" | "Set" | "Queue" | "Stack" | "InlineList" | "Dictionary", _) => {
                let full = self.arena().alloc_slice_copy(&[std_modules::STD_ROOT, "collections", real]);
                TypeKind::Named { path: full, args }
            }
            _ => return None,
        })
    }

    fn tys(&mut self, types: &'ast [&'ast Type<'ast>]) -> &'ast [&'ast Type<'ast>] {
        let out: Vec<_> = types.iter().map(|t| self.ty(t)).collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn bounds(&mut self, bounds: &'ast [TraitBound<'ast>]) -> &'ast [TraitBound<'ast>] {
        let out: Vec<_> = bounds
            .iter()
            .map(|b| TraitBound { name: self.type_name(b.name, b.span), args: self.tys(b.args), span: b.span })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }

    /// Brings generic parameters into scope (the caller truncates `types`).
    fn generics(&mut self, params: &'ast [GenericParam<'ast>]) -> &'ast [GenericParam<'ast>] {
        self.types.extend(params.iter().map(|p| p.name));
        let out: Vec<_> = params
            .iter()
            .map(|p| GenericParam { name: p.name, bounds: self.bounds(p.bounds), span: p.span })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }

    // ── Items ────────────────────────────────────────────────────────────────

    fn declared(&self, name: &'ast str) -> &'ast str {
        match self.targets.get(name) {
            Some(Target::Item(q)) => q,
            _ => name,
        }
    }

    fn item(&mut self, item: &Item<'ast>) -> Item<'ast> {
        let outer = self.types.len();
        let out = match *item {
            Item::Function(f) => {
                let generic_params = self.generics(f.generic_params);
                let mark = self.locals.len();
                let params = self.params(f.params);
                let return_type = self.return_type(f.return_type);
                let body = self.block(&f.body);
                self.locals.truncate(mark);
                Item::Function(FunctionDecl {
                    name: self.declared(f.name), generic_params, params, return_type, body, ..f
                })
            }
            Item::Struct(s) => {
                let generic_params = self.generics(s.generic_params);
                let members: Vec<_> = s.members.iter().map(|m| self.member_decl(m)).collect();
                let members = self.arena().alloc_slice_copy(&members);
                Item::Struct(StructDecl { name: self.declared(s.name), generic_params, members, ..s })
            }
            Item::Enum(e) => {
                let generic_params = self.generics(e.generic_params);
                let variants: Vec<_> = e.variants.iter().map(|v| self.variant(v)).collect();
                let variants = self.arena().alloc_slice_copy(&variants);
                Item::Enum(EnumDecl { name: self.declared(e.name), generic_params, variants, ..e })
            }
            Item::Trait(t) => {
                let generic_params = self.generics(t.generic_params);
                for i in t.items {
                    if let TraitItem::AssociatedType { name, .. } = i {
                        self.types.push(name);
                    }
                }
                let supertraits = self.bounds(t.supertraits);
                let items: Vec<_> = t.items.iter().map(|i| self.trait_item(i)).collect();
                let items = self.arena().alloc_slice_copy(&items);
                Item::Trait(TraitDecl { name: self.declared(t.name), generic_params, supertraits, items, ..t })
            }
            Item::Impl(i) => {
                let generic_params = self.generics(i.generic_params);
                Item::Impl(ImplBlock {
                    generic_params,
                    trait_path: i.trait_path.map(|p| self.path(p, i.span)),
                    trait_args: self.tys(i.trait_args),
                    target_type: self.ty(i.target_type),
                    methods: self.methods(i.methods),
                    ..i
                })
            }
            Item::Extend(x) => {
                let generic_params = self.generics(x.generic_params);
                Item::Extend(ExtendDecl {
                    generic_params,
                    target_type: self.ty(x.target_type),
                    methods: self.methods(x.methods),
                    ..x
                })
            }
            Item::Const(c) => Item::Const(ConstDecl {
                name: self.declared(c.name),
                ty: c.ty.map(|t| self.ty(t)),
                value: self.expr(c.value),
                ..c
            }),
            Item::Static(s) => Item::Static(StaticDecl {
                name: self.declared(s.name),
                ty: self.ty(s.ty),
                value: self.expr(s.value),
                ..s
            }),
            Item::TypeAlias(a) => {
                let generic_params = self.generics(a.generic_params);
                Item::TypeAlias(TypeAlias { name: self.declared(a.name), generic_params, ty: self.ty(a.ty), ..a })
            }
        };
        self.types.truncate(outer);
        out
    }

    fn params(&mut self, params: &'ast [Param<'ast>]) -> &'ast [Param<'ast>] {
        let out: Vec<_> = params
            .iter()
            .map(|p| {
                let kind = match p.kind {
                    ParamKind::Named { mutable, name, ty, default } => {
                        let ty = ty.map(|t| self.ty(t));
                        let default = default.map(|e| self.expr(e));
                        self.locals.push(name);
                        ParamKind::Named { mutable, name, ty, default }
                    }
                    ParamKind::Discard { ty } => ParamKind::Discard { ty: ty.map(|t| self.ty(t)) },
                    other @ (ParamKind::SelfVal | ParamKind::SelfMut | ParamKind::SelfRef | ParamKind::SelfRefMut) => {
                        other
                    }
                };
                Param { kind, span: p.span }
            })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn return_type(&mut self, r: Option<ReturnType<'ast>>) -> Option<ReturnType<'ast>> {
        r.map(|r| ReturnType { ty: self.ty(r.ty), ..r })
    }

    fn method(&mut self, m: &MethodDecl<'ast>) -> MethodDecl<'ast> {
        let outer = self.types.len();
        let generic_params = self.generics(m.generic_params);
        let mark = self.locals.len();
        let params = self.params(m.params);
        let return_type = self.return_type(m.return_type);
        let body = self.block(&m.body);
        self.locals.truncate(mark);
        self.types.truncate(outer);
        MethodDecl { generic_params, params, return_type, body, ..*m }
    }

    fn methods(&mut self, methods: &'ast [MethodDecl<'ast>]) -> &'ast [MethodDecl<'ast>] {
        let out: Vec<_> = methods.iter().map(|m| self.method(m)).collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn field(&mut self, f: &FieldDecl<'ast>) -> FieldDecl<'ast> {
        FieldDecl { ty: self.ty(f.ty), default: f.default.map(|e| self.expr(e)), ..*f }
    }

    fn member_decl(&mut self, m: &StructMember<'ast>) -> StructMember<'ast> {
        match *m {
            StructMember::Field(f) => StructMember::Field(self.field(&f)),
            StructMember::Method(m) => StructMember::Method(self.method(&m)),
            StructMember::Property(p) => {
                let ty = self.ty(p.ty);
                let getter = self.block(&p.getter);
                let setter = p.setter.map(|s| {
                    let mark = self.locals.len();
                    self.locals.push("value");
                    let block = self.block(&s);
                    self.locals.truncate(mark);
                    block
                });
                StructMember::Property(PropertyDecl { ty, getter, setter, ..p })
            }
        }
    }

    fn variant(&mut self, v: &EnumVariant<'ast>) -> EnumVariant<'ast> {
        let payload = match v.payload {
            EnumVariantPayload::None => EnumVariantPayload::None,
            EnumVariantPayload::Discriminant(e) => EnumVariantPayload::Discriminant(self.expr(e)),
            EnumVariantPayload::Tuple(types) => EnumVariantPayload::Tuple(self.tys(types)),
            EnumVariantPayload::Struct(fields) => {
                let out: Vec<_> = fields.iter().map(|f| self.field(f)).collect();
                EnumVariantPayload::Struct(self.arena().alloc_slice_copy(&out))
            }
        };
        EnumVariant { payload, ..*v }
    }

    fn trait_item(&mut self, item: &TraitItem<'ast>) -> TraitItem<'ast> {
        match *item {
            TraitItem::MethodSig(s) => {
                let outer = self.types.len();
                let generic_params = self.generics(s.generic_params);
                let mark = self.locals.len();
                let params = self.params(s.params);
                let return_type = self.return_type(s.return_type);
                self.locals.truncate(mark);
                self.types.truncate(outer);
                TraitItem::MethodSig(MethodSig { generic_params, params, return_type, ..s })
            }
            TraitItem::DefaultMethod(m) => TraitItem::DefaultMethod(self.method(&m)),
            other @ TraitItem::AssociatedType { .. } => other,
        }
    }

    // ── Statements ───────────────────────────────────────────────────────────

    fn block(&mut self, b: &Block<'ast>) -> Block<'ast> {
        let mark = self.locals.len();
        let out: Vec<_> = b.stmts.iter().map(|s| self.stmt(s)).collect();
        self.locals.truncate(mark);
        Block { stmts: self.arena().alloc_slice_copy(&out), span: b.span }
    }

    fn block_ref(&mut self, b: &'ast Block<'ast>) -> &'ast Block<'ast> {
        let block = self.block(b);
        self.arena().alloc(block)
    }

    fn stmt(&mut self, s: &Stmt<'ast>) -> Stmt<'ast> {
        let kind = match s.kind {
            StmtKind::Let { mutable, binding, ty, value } => {
                let value = self.expr(value);
                let ty = ty.map(|t| self.ty(t));
                self.bind_target(&binding);
                StmtKind::Let { mutable, binding, ty, value }
            }
            StmtKind::Expr(e) => StmtKind::Expr(self.expr(e)),
            StmtKind::Return(e) => StmtKind::Return(e.map(|e| self.expr(e))),
            StmtKind::Fail(e) => StmtKind::Fail(self.expr(e)),
            StmtKind::Break(e) => StmtKind::Break(e.map(|e| self.expr(e))),
            StmtKind::Continue => StmtKind::Continue,
            StmtKind::Defer(e) => StmtKind::Defer(self.expr(e)),
            StmtKind::If(i) => StmtKind::If(self.if_expr(i)),
            StmtKind::Match { scrutinee, arms } => {
                StmtKind::Match { scrutinee: self.expr(scrutinee), arms: self.arms(arms) }
            }
            StmtKind::For { binding, iter, body } => {
                let iter = self.expr(iter);
                let mark = self.locals.len();
                self.bind_target(&binding);
                let body = self.block_ref(body);
                self.locals.truncate(mark);
                StmtKind::For { binding, iter, body }
            }
            StmtKind::While { condition, body } => {
                let mark = self.locals.len();
                let condition = self.expr(condition);
                let body = self.block_ref(body);
                self.locals.truncate(mark);
                StmtKind::While { condition, body }
            }
            StmtKind::Loop(body) => StmtKind::Loop(self.block_ref(body)),
            StmtKind::Unsafe(body) => StmtKind::Unsafe(self.block_ref(body)),
            StmtKind::With { allocator, body } => {
                let allocator = match allocator {
                    AllocatorKind::Arena(SizeExpr::Expr(e)) => AllocatorKind::Arena(SizeExpr::Expr(self.expr(e))),
                    AllocatorKind::Pool { ty, count } => {
                        AllocatorKind::Pool { ty: self.ty(ty), count: self.expr(count) }
                    }
                    other @ (AllocatorKind::Arena(SizeExpr::WithUnit { .. }) | AllocatorKind::Gc | AllocatorKind::Heap) => {
                        other
                    }
                };
                StmtKind::With { allocator, body: self.block_ref(body) }
            }
            StmtKind::Using { bindings, body } => {
                let mark = self.locals.len();
                let out: Vec<_> = bindings
                    .iter()
                    .map(|b| {
                        let value = self.expr(b.value);
                        self.locals.push(b.name);
                        UsingBinding { value, ..*b }
                    })
                    .collect();
                let body = self.block_ref(body);
                self.locals.truncate(mark);
                StmtKind::Using { bindings: self.arena().alloc_slice_copy(&out), body }
            }
            StmtKind::Extract { pattern, value } => {
                let value = self.expr(value);
                self.bind_destructure(&pattern);
                StmtKind::Extract { pattern, value }
            }
            StmtKind::Try { body, catch_binding, catch_body } => {
                let body = self.block_ref(body);
                let mark = self.locals.len();
                self.locals.extend(catch_binding);
                let catch_body = catch_body.map(|b| self.block_ref(b));
                self.locals.truncate(mark);
                StmtKind::Try { body, catch_binding, catch_body }
            }
        };
        Stmt { kind, span: s.span }
    }

    fn bind_target(&mut self, target: &BindingTarget<'ast>) {
        match target {
            BindingTarget::Ident(name) => self.locals.push(name),
            BindingTarget::Destructure(p) => self.bind_destructure(p),
        }
    }

    fn bind_destructure(&mut self, pattern: &DestructurePattern<'ast>) {
        match pattern {
            DestructurePattern::Ident(name) => self.locals.push(name),
            DestructurePattern::Tuple(t) => {
                for e in t.elements {
                    self.bind_element(e);
                }
            }
            DestructurePattern::Array(a) => {
                for e in a.elements {
                    self.bind_element(e);
                }
                self.locals.extend(a.rest.flatten());
            }
            DestructurePattern::Struct(s) => {
                for f in s.fields {
                    match &f.pattern {
                        Some(p) => self.bind_destructure(p),
                        None => self.locals.push(f.field),
                    }
                }
            }
        }
    }

    fn bind_element(&mut self, element: &DestructureElement<'ast>) {
        match element {
            DestructureElement::Ident(name) => self.locals.push(name),
            DestructureElement::Wildcard => {}
            DestructureElement::Nested(p) => self.bind_destructure(p),
        }
    }

    // ── Patterns ─────────────────────────────────────────────────────────────

    /// Rewrites the type names in a pattern and binds what it binds.
    fn pattern(&mut self, p: &Pattern<'ast>) -> Pattern<'ast> {
        let kind = match p.kind {
            PatternKind::Wildcard => PatternKind::Wildcard,
            PatternKind::Literal(l) => PatternKind::Literal(l),
            PatternKind::Range { lo, hi, inclusive } => PatternKind::Range { lo, hi, inclusive },
            PatternKind::Ident { name, mutable } => {
                self.locals.push(name);
                PatternKind::Ident { name, mutable }
            }
            PatternKind::Tuple(ps) => PatternKind::Tuple(self.patterns(ps)),
            PatternKind::Or(ps) => PatternKind::Or(self.patterns(ps)),
            PatternKind::Array { elements, rest } => {
                let elements = self.patterns(elements);
                self.locals.extend(rest.flatten());
                PatternKind::Array { elements, rest }
            }
            // A bare name may be a struct in scope or an enum variant, so one
            // that is not in scope is left for sema to judge.
            PatternKind::Struct { name, fields } => PatternKind::Struct {
                name: name.map(|n| match self.targets.get(n) {
                    Some(Target::Item(q)) if !self.types.contains(&n) => q,
                    _ => n,
                }),
                fields: self.field_patterns(fields),
            },
            PatternKind::Extract(fields) => PatternKind::Extract(self.field_patterns(fields)),
            PatternKind::Enum { path, payload } => {
                // One segment is a builtin variant such as `Some(x)`.
                let path = if path.len() >= 2 { self.path(path, p.span) } else { path };
                match payload {
                    EnumPatternPayload::None => PatternKind::Enum { path, payload },
                    EnumPatternPayload::Tuple(ps) => {
                        PatternKind::Enum { path, payload: EnumPatternPayload::Tuple(self.patterns(ps)) }
                    }
                    EnumPatternPayload::Struct(fields) => {
                        let fields = self.field_patterns(fields);
                        // `shapes.Point { x }` parses as an enum variant; with
                        // the module gone it is a struct pattern.
                        if path.len() == 1 {
                            PatternKind::Struct { name: Some(path[0]), fields }
                        } else {
                            PatternKind::Enum { path, payload: EnumPatternPayload::Struct(fields) }
                        }
                    }
                }
            }
        };
        Pattern { kind, span: p.span }
    }

    fn patterns(&mut self, ps: &'ast [Pattern<'ast>]) -> &'ast [Pattern<'ast>] {
        let out: Vec<_> = ps.iter().map(|p| self.pattern(p)).collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn field_patterns(&mut self, fields: &'ast [FieldPattern<'ast>]) -> &'ast [FieldPattern<'ast>] {
        let out: Vec<_> = fields
            .iter()
            .map(|f| {
                let pattern = f.pattern.map(|p| self.pattern(&p));
                if pattern.is_none() {
                    self.locals.push(f.field);
                }
                FieldPattern { pattern, ..*f }
            })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }

    // ── Expressions ──────────────────────────────────────────────────────────

    fn expr(&mut self, e: &'ast Expr<'ast>) -> &'ast Expr<'ast> {
        let span = e.span;
        let kind = match e.kind {
            ExprKind::Lit(l) => ExprKind::Lit(self.literal(l)),
            ExprKind::Ident(name) => ExprKind::Ident(self.value_name(name, span)),
            ExprKind::SelfExpr => ExprKind::SelfExpr,
            ExprKind::Field { target, field } => {
                // `module.item` becomes the item itself.
                match self.module_of(target) {
                    Some(m) => match self.linker.member(m, field, span, self.errors) {
                        Some(Target::Item(q)) => ExprKind::Ident(q),
                        Some(Target::Builtin(b)) => ExprKind::Ident(b),
                        Some(Target::Module(_)) => {
                            self.not_an_item(field, span);
                            e.kind
                        }
                        None => e.kind,
                    },
                    None => ExprKind::Field { target: self.expr(target), field },
                }
            }
            ExprKind::BinOp { op, lhs, rhs } => ExprKind::BinOp { op, lhs: self.expr(lhs), rhs: self.expr(rhs) },
            ExprKind::UnaryOp { op, operand } => ExprKind::UnaryOp { op, operand: self.expr(operand) },
            ExprKind::Assign { op, target, value } => {
                ExprKind::Assign { op, target: self.expr(target), value: self.expr(value) }
            }
            ExprKind::Pipe { left, right } => ExprKind::Pipe { left: self.expr(left), right: self.expr(right) },
            ExprKind::Call { callee, args } => ExprKind::Call { callee: self.expr(callee), args: self.args(args) },
            ExprKind::Index { target, index } => {
                ExprKind::Index { target: self.expr(target), index: self.expr(index) }
            }
            ExprKind::OptionalChain { target, access } => {
                let access = match access {
                    OptionalAccess::Field(f) => OptionalAccess::Field(f),
                    OptionalAccess::Method { name, args } => OptionalAccess::Method { name, args: self.args(args) },
                };
                ExprKind::OptionalChain { target: self.expr(target), access }
            }
            ExprKind::Try(x) => ExprKind::Try(self.expr(x)),
            ExprKind::Await(x) => ExprKind::Await(self.expr(x)),
            ExprKind::Deref(x) => ExprKind::Deref(self.expr(x)),
            ExprKind::Borrow { mutable, place } => ExprKind::Borrow { mutable, place: self.expr(place) },
            ExprKind::Tuple(items) => ExprKind::Tuple(self.exprs(items)),
            ExprKind::Array(items) => ExprKind::Array(self.exprs(items)),
            ExprKind::Dict(entries) => {
                let out: Vec<_> = entries
                    .iter()
                    .map(|d| DictEntry { key: self.expr(d.key), value: self.expr(d.value), span: d.span })
                    .collect();
                ExprKind::Dict(self.arena().alloc_slice_copy(&out))
            }
            ExprKind::AnonObject(fields) => {
                let out: Vec<_> =
                    fields.iter().map(|f| ObjectField { value: self.expr(f.value), ..*f }).collect();
                ExprKind::AnonObject(self.arena().alloc_slice_copy(&out))
            }
            ExprKind::StructLit { path, fields } => {
                let path = self.path(path, span);
                let out: Vec<_> = fields.iter().map(|f| FieldInit { value: self.expr(f.value), ..*f }).collect();
                ExprKind::StructLit { path, fields: self.arena().alloc_slice_copy(&out) }
            }
            ExprKind::Lambda(l) => {
                let mark = self.locals.len();
                let params: Vec<_> = l
                    .params
                    .iter()
                    .map(|p| {
                        let ty = p.ty.map(|t| self.ty(t));
                        self.locals.push(p.name);
                        LambdaParam { ty, ..*p }
                    })
                    .collect();
                let body = match l.body {
                    LambdaBody::Block(b) => LambdaBody::Block(self.block(&b)),
                    LambdaBody::Expr(x) => LambdaBody::Expr(self.expr(x)),
                };
                self.locals.truncate(mark);
                let params = self.arena().alloc_slice_copy(&params);
                ExprKind::Lambda(self.arena().alloc(Lambda { params, body, ..*l }))
            }
            ExprKind::Block(b) => ExprKind::Block(self.block_ref(b)),
            ExprKind::Unsafe(b) => ExprKind::Unsafe(self.block_ref(b)),
            ExprKind::If(i) => ExprKind::If(self.if_expr(i)),
            ExprKind::Match(m) => {
                let scrutinee = self.expr(m.scrutinee);
                let arms = self.arms(m.arms);
                ExprKind::Match(self.arena().alloc(MatchExpr { scrutinee, arms, span: m.span }))
            }
            ExprKind::OrElse { expr, fallback } => {
                let expr = self.expr(expr);
                let fallback = match fallback {
                    OrElseFallback::Expr(x) => OrElseFallback::Expr(self.expr(x)),
                    OrElseFallback::Return(x) => OrElseFallback::Return(x.map(|x| self.expr(x))),
                    other @ (OrElseFallback::Continue | OrElseFallback::Break) => other,
                };
                ExprKind::OrElse { expr, fallback }
            }
            ExprKind::As { expr, ty } => ExprKind::As { expr: self.expr(expr), ty: self.ty(ty) },
            ExprKind::ShortDecl { name, value } => {
                let value = self.expr(value);
                self.locals.push(name);
                ExprKind::ShortDecl { name, value }
            }
        };
        self.arena().alloc(Expr { kind, span })
    }

    fn exprs(&mut self, items: &'ast [&'ast Expr<'ast>]) -> &'ast [&'ast Expr<'ast>] {
        let out: Vec<_> = items.iter().map(|x| self.expr(x)).collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn args(&mut self, args: &'ast [Arg<'ast>]) -> &'ast [Arg<'ast>] {
        let out: Vec<_> = args
            .iter()
            .map(|a| {
                let kind = match a.kind {
                    ArgKind::Positional(x) => ArgKind::Positional(self.expr(x)),
                    ArgKind::Named { name, value } => ArgKind::Named { name, value: self.expr(value) },
                };
                Arg { kind, span: a.span }
            })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn literal(&mut self, l: Literal<'ast>) -> Literal<'ast> {
        match l {
            Literal::InterpolatedStr(parts) => Literal::InterpolatedStr(self.parts(parts)),
            Literal::InterpolatedVerbatimStr(parts) => Literal::InterpolatedVerbatimStr(self.parts(parts)),
            other => other,
        }
    }

    fn parts(&mut self, parts: &'ast [InterpolationPart<'ast>]) -> &'ast [InterpolationPart<'ast>] {
        let out: Vec<_> = parts
            .iter()
            .map(|p| match *p {
                InterpolationPart::Text(t) => InterpolationPart::Text(t),
                InterpolationPart::Expr { expr, spec } => InterpolationPart::Expr { expr: self.expr(expr), spec },
            })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }

    fn branch(&mut self, b: IfBranchBody<'ast>) -> IfBranchBody<'ast> {
        match b {
            IfBranchBody::Block(b) => IfBranchBody::Block(self.block(&b)),
            IfBranchBody::Expr(x) => IfBranchBody::Expr(self.expr(x)),
        }
    }

    fn if_expr(&mut self, i: &'ast IfExpr<'ast>) -> &'ast IfExpr<'ast> {
        let mark = self.locals.len();
        let condition = self.expr(i.condition);
        let then_body = self.branch(i.then_body);
        let elif: Vec<_> = i
            .elif_branches
            .iter()
            .map(|b| ElifBranch { condition: self.expr(b.condition), body: self.branch(b.body), span: b.span })
            .collect();
        let else_body = i.else_body.map(|b| self.branch(b));
        self.locals.truncate(mark);
        let elif_branches = self.arena().alloc_slice_copy(&elif);
        self.arena().alloc(IfExpr { condition, then_body, elif_branches, else_body, span: i.span })
    }

    fn arms(&mut self, arms: &'ast [MatchArm<'ast>]) -> &'ast [MatchArm<'ast>] {
        let out: Vec<_> = arms
            .iter()
            .map(|a| {
                let mark = self.locals.len();
                let pattern = self.pattern(&a.pattern);
                let guard = a.guard.map(|g| self.expr(g));
                let body = match a.body {
                    MatchArmBody::Expr(x) => MatchArmBody::Expr(self.expr(x)),
                    MatchArmBody::Block(b) => MatchArmBody::Block(self.block(&b)),
                };
                self.locals.truncate(mark);
                MatchArm { pattern, guard, body, span: a.span }
            })
            .collect();
        self.arena().alloc_slice_copy(&out)
    }
}
