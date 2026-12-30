//! What a module may reach through a value (MODULE_DESIGN.md 2.3 and 2.4):
//! `pub` on struct fields and methods, and a trait's methods only where the
//! trait is in scope.
//!
//! Whether a module may name an item is decided while linking. Fields and
//! methods are reached through a value, so they are checked here, after sema
//! has given every receiver a type.

use std::collections::HashMap;

use ubel_stratum::{
    ast::{
        common::Visibility,
        declarations::{MethodDecl, StructMember, TraitItem},
        expressions::{ArgKind, Expr, ExprKind, OptionalAccess},
        literals::{InterpolationPart, Literal},
        patterns::{DestructurePattern, FieldPattern, Pattern, PatternKind, EnumPatternPayload},
        root::{Item, Program},
        statements::{BindingTarget, Stmt, StmtKind},
        types::{Type, TypeKind},
        visitor::{walk_expr, walk_stmt, AstVisitor},
    },
    error_management::errors::NameError,
    lexer::Span,
    sema::{
        sema_context::SemaContext,
        type_table::{SemaType, TypeId},
    },
};

use super::{link::Scopes, source::SourceMap};

#[derive(Clone, Copy)]
struct Member<'m> {
    public: bool,
    module: &'m str,
    span:   Span,
}

/// One place a method of a type comes from.
#[derive(Clone, Copy)]
struct Method<'a, 'm> {
    member: Member<'m>,
    /// The trait, for a method the type has by implementing one.
    via:    Option<&'a str>,
}

struct Trait<'a, 'm> {
    public:  bool,
    /// `None` for a prelude trait, which is in scope everywhere.
    module:  Option<&'m str>,
    span:    Span,
    methods: Vec<&'a str>,
}

#[derive(Default)]
struct Shape<'a, 'm> {
    module:  Option<&'m str>,
    /// In declaration order, each with the name its own type's members are
    /// filed under.
    fields:  Vec<(&'a str, Member<'m>, Option<&'a str>)>,
    methods: HashMap<&'a str, Vec<Method<'a, 'm>>>,
}

/// The name methods are filed under, for a type as written.
fn key_of_type<'a>(ty: &Type<'a>) -> Option<&'a str> {
    Some(match ty.kind {
        TypeKind::Named { path, .. } => path.last()?,
        TypeKind::Reference { inner, .. } | TypeKind::Optional(inner) => return key_of_type(inner),
        TypeKind::Int => "int",
        TypeKind::Uint => "uint",
        TypeKind::Long => "long",
        TypeKind::Ulong => "ulong",
        TypeKind::Float => "float",
        TypeKind::Double => "double",
        TypeKind::Bool => "bool",
        TypeKind::Char => "char",
        TypeKind::Str => "string",
        TypeKind::List(_) => "List",
        TypeKind::Dictionary(_) => "Dictionary",
        TypeKind::Set(_) => "Set",
        TypeKind::Queue(_) => "Queue",
        TypeKind::Stack(_) => "Stack",
        TypeKind::InlineList(_) => "InlineList",
        _ => return None,
    })
}

struct Check<'a, 'c, 'm> {
    ctx:    &'c SemaContext,
    map:    &'m SourceMap,
    shapes: HashMap<&'a str, Shape<'a, 'm>>,
    traits: HashMap<&'a str, Trait<'a, 'm>>,
    scopes: &'c Scopes<'a>,
    errors: Vec<NameError>,
}

/// Every use of a private field or method from outside its module, and of a
/// trait's method where the trait is not in scope.
pub(crate) fn check<'a>(
    program: &Program<'a>,
    ctx:     &SemaContext,
    map:     &SourceMap,
    scopes:  &Scopes<'a>,
) -> Vec<NameError> {
    let mut check =
        Check { ctx, map, shapes: HashMap::new(), traits: HashMap::new(), scopes, errors: Vec::new() };
    check.collect(program);
    for item in program.items {
        check.visit_item(item);
    }
    check.errors
}

impl<'a, 'c, 'm> Check<'a, 'c, 'm> {
    fn module(&self, span: Span) -> Option<&'m str> {
        let map: &'m SourceMap = self.map;
        map.file_of(span).map(|f| f.module.as_str())
    }

    fn method(&mut self, owner: &'a str, name: &'a str, method: Method<'a, 'm>) {
        self.shapes.entry(owner).or_default().methods.entry(name).or_default().push(method);
    }

    /// A method of the type itself, written in `decl`.
    fn inherent(&mut self, owner: &'a str, decl: &MethodDecl<'a>, public: bool) {
        let Some(module) = self.module(decl.span) else { return };
        let member = Member { public, module, span: decl.span };
        self.method(owner, decl.name, Method { member, via: None });
    }

    /// The methods `owner` has by implementing the trait `name`: those the
    /// implementation writes and the defaults it leaves. They are as visible
    /// as the trait.
    fn implemented(&mut self, owner: &'a str, name: &'a str, written: &[MethodDecl<'a>], at: Span) {
        let Some(found) = self.traits.get(name) else { return };
        // A private trait is only visible in its own module.
        let Some(module) = found.module.or_else(|| self.module(at)) else { return };
        let (public, span) = (found.public, found.span);
        let mut names = found.methods.clone();
        names.extend(written.iter().map(|m| m.name).filter(|n| !found.methods.contains(n)));
        for method in names {
            let span = written.iter().find(|m| m.name == method).map_or(span, |m| m.span);
            let member = Member { public, module, span };
            self.method(owner, method, Method { member, via: Some(name) });
        }
    }

    fn collect(&mut self, program: &Program<'a>) {
        for item in program.items {
            let Item::Trait(t) = item else { continue };
            let module = self.module(t.span);
            let methods = t
                .items
                .iter()
                .filter_map(|i| match i {
                    TraitItem::MethodSig(s) => Some(s.name),
                    TraitItem::DefaultMethod(m) => Some(m.name),
                    TraitItem::AssociatedType { .. } => None,
                })
                .collect();
            let public = t.visibility == Visibility::Public || module.is_none();
            self.traits.insert(t.name, Trait { public, module, span: t.span, methods });
        }
        for item in program.items {
            match item {
                Item::Struct(s) => {
                    let Some(module) = self.module(s.span) else { continue };
                    self.shapes.entry(s.name).or_default().module = Some(module);
                    for member in s.members {
                        let (name, visibility, span, ty) = match member {
                            StructMember::Field(f) => (f.name, f.visibility, f.span, f.ty),
                            StructMember::Property(p) => (p.name, p.visibility, p.span, p.ty),
                            StructMember::Method(m) => {
                                self.inherent(s.name, m, m.visibility == Visibility::Public);
                                continue;
                            }
                        };
                        let field = Member { public: visibility == Visibility::Public, module, span };
                        self.shapes.entry(s.name).or_default().fields.push((name, field, key_of_type(ty)));
                    }
                }
                Item::Impl(i) => {
                    let Some(owner) = key_of_type(i.target_type) else { continue };
                    match i.trait_path.and_then(|p| p.last().copied()) {
                        Some(name) => self.implemented(owner, name, i.methods, i.span),
                        None => {
                            for m in i.methods {
                                self.inherent(owner, m, m.visibility == Visibility::Public);
                            }
                        }
                    }
                }
                Item::Extend(x) => {
                    let Some(owner) = key_of_type(x.target_type) else { continue };
                    for m in x.methods {
                        self.inherent(owner, m, m.visibility == Visibility::Public);
                    }
                }
                // `Trait.method(x)` names the trait itself.
                Item::Trait(t) => {
                    let public = self.traits.get(t.name).is_some_and(|found| found.public);
                    for i in t.items {
                        if let TraitItem::DefaultMethod(m) = i {
                            self.inherent(t.name, m, public);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The type name a receiver's members are filed under.
    ///
    /// The parser gives each step of a dotted name (`a.b.c`) the span of the
    /// whole, so sema's table of expression types holds only the last step's.
    /// A local is therefore looked up by its definition, and a field through
    /// the declared type of the step before it.
    fn key_of_receiver(&self, e: &Expr<'a>) -> Option<&'a str> {
        match e.kind {
            ExprKind::Ident(name) => self
                .ctx
                .resolutions
                .get(e.span)
                .and_then(|def| self.ctx.def_types.get(&def).copied())
                .and_then(|ty| self.key_of_sema(ty))
                // `Type.method`: the receiver is the type's own name.
                .or_else(|| self.shapes.get_key_value(name).map(|(k, _)| *k)),
            ExprKind::Field { target, field } if target.span == e.span => {
                let owner = self.key_of_receiver(target)?;
                let shape = self.shapes.get(owner)?;
                let key = shape.fields.iter().find(|(n, _, _)| *n == field)?.2?;
                self.shapes.get_key_value(key).map(|(k, _)| *k)
            }
            _ => self.ctx.expr_types.get(&e.span).and_then(|&ty| self.key_of_sema(ty)),
        }
    }

    fn key_of_sema(&self, mut id: TypeId) -> Option<&'a str> {
        loop {
            let key = match self.ctx.types.get(id) {
                SemaType::Named { def, .. } => {
                    let name: &str = &self.ctx.symbols.lookup(*def).name;
                    return self.shapes.get_key_value(name).map(|(k, _)| *k);
                }
                SemaType::Reference { inner, .. }
                | SemaType::ArenaRef { inner, .. }
                | SemaType::PoolRef { inner, .. }
                | SemaType::OwnedRef { inner, .. } => {
                    id = *inner;
                    continue;
                }
                SemaType::GcRef(inner)
                | SemaType::Unique(inner)
                | SemaType::Shared(inner)
                | SemaType::SyncShared(inner)
                | SemaType::Optional(inner) => {
                    id = *inner;
                    continue;
                }
                SemaType::Int => "int",
                SemaType::Uint => "uint",
                SemaType::Long => "long",
                SemaType::Ulong => "ulong",
                SemaType::Float => "float",
                SemaType::Double => "double",
                SemaType::Bool => "bool",
                SemaType::Char => "char",
                SemaType::Str => "string",
                SemaType::List(_) => "List",
                SemaType::Dictionary(..) => "Dictionary",
                SemaType::Set(_) => "Set",
                SemaType::Queue(_) => "Queue",
                SemaType::Stack(_) => "Stack",
                SemaType::InlineList(_) => "InlineList",
                _ => return None,
            };
            return self.shapes.get_key_value(key).map(|(k, _)| *k);
        }
    }

    fn report(&mut self, owner: &str, name: &str, member: Member<'m>, at: Span) {
        let Some(here) = self.module(at) else { return };
        if member.public || member.module == here {
            return;
        }
        let owner = owner.rsplit("::").next().unwrap_or(owner);
        self.errors.push(NameError::PrivateItem {
            name: format!("{}.{}", owner, name),
            module: member.module.to_string(),
            span: at,
            declared_at: member.span,
        });
    }

    /// `owner.name`, or with `called` `owner.name(..)`. A type may have a
    /// field and a method of one name: a call reaches the method, anything
    /// else the field.
    fn member(&mut self, owner: &'a str, name: &str, called: bool, at: Span) {
        let Some(shape) = self.shapes.get(owner) else { return };
        let providers = shape.methods.get(name);
        if let Some(&(_, field, _)) = shape.fields.iter().find(|(n, _, _)| *n == name) {
            if !called || providers.is_none() {
                self.report(owner, name, field, at);
                return;
            }
        }
        let Some(providers) = providers else { return };
        let Some(here) = self.module(at) else { return };
        let visible = |m: &Method<'a, 'm>| m.member.public || m.member.module == here;
        // A method of the type itself comes before any trait's.
        let own: Vec<Method<'a, 'm>> = providers.iter().filter(|m| m.via.is_none()).copied().collect();
        let providers = if own.is_empty() { providers.clone() } else { own };
        let Some(first) = providers.iter().find(|m| visible(m)).copied() else {
            self.report(owner, name, providers[0].member, at);
            return;
        };
        let reachable = providers.iter().filter(|m| visible(m)).any(|m| self.in_scope(m.via, here));
        if !reachable {
            self.not_summoned(name, first.via, at);
        }
    }

    fn in_scope(&self, via: Option<&'a str>, module: &str) -> bool {
        let Some(name) = via else { return true };
        let prelude = self.traits.get(name).is_some_and(|t| t.module.is_none());
        prelude || self.scopes.get(module).is_some_and(|names| names.contains(name))
    }

    fn not_summoned(&mut self, method: &str, via: Option<&str>, at: Span) {
        let Some(name) = via else { return };
        let Some(module) = self.traits.get(name).and_then(|t| t.module) else { return };
        self.errors.push(NameError::TraitNotInScope {
            method: method.to_string(),
            trait_name: name.rsplit("::").next().unwrap_or(name).to_string(),
            module: module.to_string(),
            span: at,
        });
    }

    /// A struct literal sets or defaults every field, so one private field
    /// keeps other modules from building the struct.
    fn literal(&mut self, path: &[&str], at: Span) {
        let [name] = path else { return };
        let Some(shape) = self.shapes.get(name) else { return };
        let Some(here) = self.module(at) else { return };
        if shape.module == Some(here) {
            return;
        }
        if let Some(&(field, member, _)) = shape.fields.iter().find(|(_, m, _)| !m.public) {
            self.report(name, field, member, at);
        }
    }

    fn field_patterns(&mut self, owner: Option<&'a str>, fields: &[FieldPattern<'a>], at: Span) {
        for f in fields {
            if let Some(owner) = owner {
                self.member(owner, f.field, false, at);
            }
            if let Some(p) = &f.pattern {
                self.pattern(p, None);
            }
        }
    }

    /// `scrutinee` is the matched value's type name, for `extract` patterns.
    fn pattern(&mut self, p: &Pattern<'a>, scrutinee: Option<&'a str>) {
        match p.kind {
            PatternKind::Struct { name, fields } => {
                // A name that is no struct is an enum variant: it has no private fields.
                let owner = match name {
                    Some(n) => self.shapes.get_key_value(n).map(|(k, _)| *k),
                    None => scrutinee,
                };
                self.field_patterns(owner, fields, p.span);
            }
            PatternKind::Extract(fields) => self.field_patterns(scrutinee, fields, p.span),
            PatternKind::Or(ps) => {
                for inner in ps {
                    self.pattern(inner, scrutinee);
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Array { elements: ps, .. } => {
                for inner in ps {
                    self.pattern(inner, None);
                }
            }
            PatternKind::Enum { payload, .. } => match payload {
                EnumPatternPayload::None => {}
                EnumPatternPayload::Tuple(ps) => {
                    for inner in ps {
                        self.pattern(inner, None);
                    }
                }
                EnumPatternPayload::Struct(fields) => self.field_patterns(None, fields, p.span),
            },
            PatternKind::Wildcard
            | PatternKind::Literal(_)
            | PatternKind::Range { .. }
            | PatternKind::Ident { .. } => {}
        }
    }

    fn destructure(&mut self, pattern: &DestructurePattern<'a>, value: &Expr<'a>) {
        if let DestructurePattern::Struct(s) = pattern {
            if let Some(owner) = self.key_of_receiver(value) {
                for f in s.fields {
                    self.member(owner, f.field, false, value.span);
                }
            }
        }
    }
}

impl<'a, 'c, 'm> AstVisitor<'a> for Check<'a, 'c, 'm> {
    fn visit_stmt(&mut self, s: &'a Stmt<'a>) {
        match s.kind {
            StmtKind::Match { scrutinee, arms } => {
                let owner = self.key_of_receiver(scrutinee);
                for arm in arms {
                    self.pattern(&arm.pattern, owner);
                }
            }
            StmtKind::Extract { pattern, value } => self.destructure(&pattern, value),
            StmtKind::Let { binding: BindingTarget::Destructure(pattern), value, .. } => {
                self.destructure(&pattern, value)
            }
            _ => {}
        }
        walk_stmt(self, s)
    }

    fn visit_expr(&mut self, e: &'a Expr<'a>) {
        match e.kind {
            ExprKind::Field { target, field } => {
                if let Some(owner) = self.key_of_receiver(target) {
                    self.member(owner, field, false, e.span);
                }
            }
            // A method call. The callee is judged here as a call, so it is not
            // walked as a field access as well.
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { target, field } = callee.kind {
                    if let Some(owner) = self.key_of_receiver(target) {
                        self.member(owner, field, true, callee.span);
                    }
                    self.visit_expr(target);
                    for arg in args {
                        match arg.kind {
                            ArgKind::Positional(value) | ArgKind::Named { value, .. } => self.visit_expr(value),
                        }
                    }
                    return;
                }
            }
            ExprKind::OptionalChain { target, access } => {
                let (name, called) = match access {
                    OptionalAccess::Field(f) => (f, false),
                    OptionalAccess::Method { name, .. } => (name, true),
                };
                if let Some(owner) = self.key_of_receiver(target) {
                    self.member(owner, name, called, e.span);
                }
            }
            ExprKind::StructLit { path, .. } => self.literal(path, e.span),
            ExprKind::Match(m) => {
                let owner = self.key_of_receiver(m.scrutinee);
                for arm in m.arms {
                    self.pattern(&arm.pattern, owner);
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
