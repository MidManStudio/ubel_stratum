//! Every written type names something.
//!
//! Type inference gives a name it does not know the type `Unknown`, which
//! unifies with every type, so a misspelt or missing type (`let x: Nope = 1`)
//! silently turned checking off for the value. This pass reports it as
//! `NAME-001`, in every position a type can be written.
//!
//! Trait names (bounds, `impl` heads, `dyn`), struct literals and
//! `Enum.Variant` patterns are checked where they are resolved (`TYPE-122`,
//! `NAME-001`, `NAME-004`), so only their type arguments are looked at here.

use std::collections::HashSet;

use crate::{
    ast::{
        common::{GenericParam, TraitBound},
        declarations::{EnumVariantPayload, MethodDecl, Param, ParamKind, StructMember, TraitItem},
        expressions::{Expr, ExprKind},
        literals::{InterpolationPart, Literal},
        patterns::{EnumPatternPayload, FieldPattern, Pattern, PatternKind},
        root::{ImportItems, ImportKind, Item, Program},
        statements::{AllocatorKind, Stmt, StmtKind},
        types::{Type, TypeKind},
        visitor::{walk_expr, walk_stmt, AstVisitor},
    },
    builtins::std_modules,
    error_management::{errors::NameError, ErrorManager},
    lexer::Span,
};

use super::{name_resolution::edit_distance, type_table::SyncKind};

/// Builtin types written like declared ones. The sync types are
/// `SyncKind::from_name`; `int`, `List<T>` and the rest have their own
/// `TypeKind` and never reach this pass as names.
const BUILTIN_TYPES: &[&str] =
    &["Unique", "Shared", "SyncShared", "Ptr", "Pool", "Handle", "Duration", "Instant", "Bencher", "Str"];

struct Names<'a, 'e> {
    /// Structs, enums, traits, type aliases and imported names.
    declared: HashSet<&'a str>,
    /// Enum variants with named fields, which a pattern may write bare.
    variants: HashSet<&'a str>,
    /// `Self`, generic parameters and associated types in scope.
    scope:    Vec<&'a str>,
    errors:   &'e mut ErrorManager,
}

/// Report every type that names nothing.
pub(crate) fn check<'a>(program: &Program<'a>, errors: &mut ErrorManager) {
    let mut declared = HashSet::new();
    let mut variants = HashSet::new();
    for item in program.items {
        if let Item::Enum(e) = item {
            variants.extend(
                e.variants
                    .iter()
                    .filter(|v| matches!(v.payload, EnumVariantPayload::Struct(_)))
                    .map(|v| v.name),
            );
        }
        match item {
            Item::Struct(s) => declared.insert(s.name),
            Item::Enum(e) => declared.insert(e.name),
            Item::Trait(t) => declared.insert(t.name),
            Item::TypeAlias(a) => declared.insert(a.name),
            _ => false,
        };
    }
    // An import that fails to resolve is reported once; its uses are not.
    for import in program.imports {
        match import.kind {
            ImportKind::Summon { path, alias } => declared.extend(alias.or(path.last().copied())),
            ImportKind::FromSummon { items, .. } => match items {
                ImportItems::Single(item) => {
                    declared.insert(item.local_name());
                }
                ImportItems::List(items) => declared.extend(items.iter().map(|i| i.local_name())),
            },
        }
    }
    let mut names = Names { declared, variants, scope: Vec::new(), errors };
    for item in program.items {
        if !item_span(item).is_prelude() {
            names.item(item);
        }
    }
}

fn item_span(item: &Item<'_>) -> Span {
    match item {
        Item::Function(f) => f.span,
        Item::Struct(s) => s.span,
        Item::Enum(e) => e.span,
        Item::Trait(t) => t.span,
        Item::Impl(i) => i.span,
        Item::Extend(x) => x.span,
        Item::Const(c) => c.span,
        Item::Static(s) => s.span,
        Item::TypeAlias(a) => a.span,
    }
}

impl<'a, 'e> Names<'a, 'e> {
    fn known(&self, name: &str) -> bool {
        self.declared.contains(name)
            || self.scope.iter().any(|n| *n == name)
            || BUILTIN_TYPES.contains(&name)
            || SyncKind::from_name(name).is_some()
    }

    fn unknown(&mut self, name: &str, span: Span) {
        let similar = self
            .declared
            .iter()
            .chain(self.scope.iter())
            .copied()
            .chain(BUILTIN_TYPES.iter().copied())
            .filter(|known| edit_distance(known, name) <= 1)
            .min();
        self.errors.add_name_error(NameError::UndefinedName {
            name: name.to_string(),
            span,
            did_you_mean: similar.map(str::to_string),
        });
    }

    // ── Types ────────────────────────────────────────────────────────────────

    fn ty(&mut self, ty: &Type<'a>) {
        match ty.kind {
            TypeKind::Named { path, args } => {
                self.tys(args);
                let Some(&head) = path.first() else { return };
                if path.len() == 1 {
                    if !self.known(head) {
                        self.unknown(head, ty.span);
                    }
                    return;
                }
                // A path is a builtin written in full (`std.sync.Mutex`) or an
                // associated type (`T.Item`, `Self.Out`), which is reported
                // where it is declared until it is supported.
                let builtin = std_modules::resolve_std_member(path).is_some();
                if !builtin && !self.scope.iter().any(|n| *n == head) {
                    self.unknown(&path.join("."), ty.span);
                }
            }
            TypeKind::Dyn { args, .. } => self.tys(args),
            TypeKind::List(t)
            | TypeKind::Set(t)
            | TypeKind::Queue(t)
            | TypeKind::Stack(t)
            | TypeKind::InlineList(t)
            | TypeKind::Task(t) => {
                if let Some(t) = t {
                    self.ty(t);
                }
            }
            TypeKind::Dictionary(kv) => {
                if let Some((k, v)) = kv {
                    self.ty(k);
                    self.ty(v);
                }
            }
            TypeKind::Tuple(types) => self.tys(types),
            TypeKind::Array { elem: t, .. }
            | TypeKind::Slice(t)
            | TypeKind::Fallible(t)
            | TypeKind::Optional(t)
            | TypeKind::Reference { inner: t, .. } => self.ty(t),
            TypeKind::Function(f) => {
                self.tys(f.params);
                if let Some(r) = f.return_type {
                    self.ty(r);
                }
            }
            TypeKind::Int | TypeKind::Uint | TypeKind::Long | TypeKind::Ulong | TypeKind::Short
            | TypeKind::Ushort | TypeKind::Byte | TypeKind::Ubyte | TypeKind::Float | TypeKind::Double
            | TypeKind::Bool | TypeKind::Char | TypeKind::Str | TypeKind::Void | TypeKind::I8
            | TypeKind::I16 | TypeKind::I32 | TypeKind::I64 | TypeKind::U8 | TypeKind::U16
            | TypeKind::U32 | TypeKind::U64 | TypeKind::F32 | TypeKind::F64 | TypeKind::Isize
            | TypeKind::Usize | TypeKind::Infer => {}
        }
    }

    fn tys(&mut self, types: &[&Type<'a>]) {
        for t in types {
            self.ty(t);
        }
    }

    /// `extend Box<T> { .. }` without `<T>` is an older form the language
    /// keeps: a name in the arguments of an `impl` or `extend` target that
    /// nothing declares leaves that position open, and is that name inside the
    /// block. Only the target's own name (`head`) has to exist.
    fn open_names(&mut self, ty: &Type<'a>, head: bool) {
        match ty.kind {
            TypeKind::Named { path, args } => {
                if let [name] = path {
                    if !head && args.is_empty() && !self.known(name) {
                        self.scope.push(name);
                    }
                }
                for a in args {
                    self.open_names(a, false);
                }
            }
            TypeKind::List(t)
            | TypeKind::Set(t)
            | TypeKind::Queue(t)
            | TypeKind::Stack(t)
            | TypeKind::InlineList(t)
            | TypeKind::Task(t) => {
                if let Some(t) = t {
                    self.open_names(t, false);
                }
            }
            TypeKind::Dictionary(Some((k, v))) => {
                self.open_names(k, false);
                self.open_names(v, false);
            }
            TypeKind::Tuple(types) => {
                for t in types {
                    self.open_names(t, false);
                }
            }
            TypeKind::Array { elem: t, .. }
            | TypeKind::Slice(t)
            | TypeKind::Fallible(t)
            | TypeKind::Optional(t)
            | TypeKind::Reference { inner: t, .. } => self.open_names(t, false),
            _ => {}
        }
    }

    // ── Declarations ─────────────────────────────────────────────────────────

    fn bounds(&mut self, bounds: &[TraitBound<'a>]) {
        for b in bounds {
            self.tys(b.args);
        }
    }

    /// Bring generic parameters into scope (the caller truncates).
    fn generics(&mut self, params: &[GenericParam<'a>]) {
        self.scope.extend(params.iter().map(|p| p.name));
        for p in params {
            self.bounds(p.bounds);
        }
    }

    fn params(&mut self, params: &[Param<'a>]) {
        for p in params {
            match p.kind {
                ParamKind::Named { ty: Some(t), .. } | ParamKind::Discard { ty: Some(t) } => self.ty(t),
                ParamKind::Named { .. }
                | ParamKind::Discard { .. }
                | ParamKind::SelfVal
                | ParamKind::SelfMut
                | ParamKind::SelfRef
                | ParamKind::SelfRefMut => {}
            }
        }
    }

    fn method(&mut self, m: &MethodDecl<'a>) {
        let outer = self.scope.len();
        self.generics(m.generic_params);
        self.params(m.params);
        if let Some(r) = m.return_type {
            self.ty(r.ty);
        }
        self.visit_block(&m.body);
        self.scope.truncate(outer);
    }

    fn item(&mut self, item: &Item<'a>) {
        let outer = self.scope.len();
        match *item {
            Item::Function(f) => {
                self.generics(f.generic_params);
                self.params(f.params);
                if let Some(r) = f.return_type {
                    self.ty(r.ty);
                }
                self.visit_block(&f.body);
            }
            Item::Struct(s) => {
                self.scope.push("Self");
                self.generics(s.generic_params);
                for member in s.members {
                    match member {
                        StructMember::Field(f) => self.ty(f.ty),
                        StructMember::Property(p) => {
                            self.ty(p.ty);
                            self.visit_block(&p.getter);
                            if let Some(setter) = &p.setter {
                                self.visit_block(setter);
                            }
                        }
                        StructMember::Method(m) => self.method(m),
                    }
                }
            }
            Item::Enum(e) => {
                self.scope.push("Self");
                self.generics(e.generic_params);
                for v in e.variants {
                    match v.payload {
                        EnumVariantPayload::Tuple(types) => self.tys(types),
                        EnumVariantPayload::Struct(fields) => {
                            for f in fields {
                                self.ty(f.ty);
                            }
                        }
                        EnumVariantPayload::Discriminant(value) => self.visit_expr(value),
                        EnumVariantPayload::None => {}
                    }
                }
            }
            Item::Trait(t) => {
                self.scope.push("Self");
                self.generics(t.generic_params);
                for i in t.items {
                    if let TraitItem::AssociatedType { name, .. } = i {
                        self.scope.push(name);
                    }
                }
                self.bounds(t.supertraits);
                for i in t.items {
                    match i {
                        TraitItem::MethodSig(s) => {
                            let inner = self.scope.len();
                            self.generics(s.generic_params);
                            self.params(s.params);
                            if let Some(r) = s.return_type {
                                self.ty(r.ty);
                            }
                            self.scope.truncate(inner);
                        }
                        TraitItem::DefaultMethod(m) => self.method(m),
                        TraitItem::AssociatedType { .. } => {}
                    }
                }
            }
            Item::Impl(i) => {
                self.scope.push("Self");
                self.generics(i.generic_params);
                self.open_names(i.target_type, true);
                self.tys(i.trait_args);
                self.ty(i.target_type);
                for m in i.methods {
                    self.method(m);
                }
            }
            Item::Extend(x) => {
                self.scope.push("Self");
                self.generics(x.generic_params);
                self.open_names(x.target_type, true);
                self.ty(x.target_type);
                for m in x.methods {
                    self.method(m);
                }
            }
            Item::Const(c) => {
                if let Some(t) = c.ty {
                    self.ty(t);
                }
                self.visit_expr(c.value);
            }
            Item::Static(s) => {
                self.ty(s.ty);
                self.visit_expr(s.value);
            }
            Item::TypeAlias(a) => {
                self.generics(a.generic_params);
                self.ty(a.ty);
            }
        }
        self.scope.truncate(outer);
    }

    // ── Patterns ─────────────────────────────────────────────────────────────

    fn pattern(&mut self, p: &Pattern<'a>) {
        match p.kind {
            PatternKind::Struct { name, fields } => {
                if let Some(name) = name {
                    if !self.known(name) && !self.variants.contains(name) {
                        self.unknown(name, p.span);
                    }
                }
                self.field_patterns(fields);
            }
            PatternKind::Extract(fields) => self.field_patterns(fields),
            PatternKind::Tuple(ps) | PatternKind::Or(ps) | PatternKind::Array { elements: ps, .. } => {
                for inner in ps {
                    self.pattern(inner);
                }
            }
            PatternKind::Enum { payload, .. } => match payload {
                EnumPatternPayload::Tuple(ps) => {
                    for inner in ps {
                        self.pattern(inner);
                    }
                }
                EnumPatternPayload::Struct(fields) => self.field_patterns(fields),
                EnumPatternPayload::None => {}
            },
            PatternKind::Wildcard
            | PatternKind::Literal(_)
            | PatternKind::Range { .. }
            | PatternKind::Ident { .. } => {}
        }
    }

    fn field_patterns(&mut self, fields: &[FieldPattern<'a>]) {
        for f in fields {
            if let Some(p) = &f.pattern {
                self.pattern(p);
            }
        }
    }
}

impl<'a, 'e> AstVisitor<'a> for Names<'a, 'e> {
    fn visit_stmt(&mut self, s: &'a Stmt<'a>) {
        match s.kind {
            StmtKind::Let { ty: Some(t), .. } => self.ty(t),
            StmtKind::With { allocator: AllocatorKind::Pool { ty, .. }, .. } => self.ty(ty),
            StmtKind::Match { arms, .. } => {
                for arm in arms {
                    self.pattern(&arm.pattern);
                }
            }
            _ => {}
        }
        walk_stmt(self, s)
    }

    fn visit_expr(&mut self, e: &'a Expr<'a>) {
        match e.kind {
            ExprKind::As { ty, .. } => self.ty(ty),
            ExprKind::Lambda(l) => {
                for p in l.params {
                    if let Some(t) = p.ty {
                        self.ty(t);
                    }
                }
            }
            ExprKind::Match(m) => {
                for arm in m.arms {
                    self.pattern(&arm.pattern);
                }
            }
            // The shared walker does not enter the holes of `$"{..}"`.
            ExprKind::Lit(Literal::InterpolatedStr(parts) | Literal::InterpolatedVerbatimStr(parts)) => {
                for part in parts {
                    if let InterpolationPart::Expr { expr, .. } = part {
                        self.visit_expr(expr);
                    }
                }
            }
            _ => {}
        }
        walk_expr(self, e)
    }
}
