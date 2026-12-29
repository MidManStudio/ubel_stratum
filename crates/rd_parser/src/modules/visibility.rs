//! `pub` on struct fields and methods across modules (MODULE_DESIGN.md 2.3).
//!
//! Whether a module may name an item is decided while linking. Fields and
//! methods are reached through a value, so they are checked here, after sema
//! has given every receiver a type.

use std::collections::HashMap;

use ubel_stratum::{
    ast::{
        common::Visibility,
        declarations::{MethodDecl, StructMember, TraitItem},
        expressions::{Expr, ExprKind, OptionalAccess},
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

use super::source::SourceMap;

#[derive(Clone, Copy)]
struct Member<'m> {
    public: bool,
    module: &'m str,
    span:   Span,
}

#[derive(Default)]
struct Shape<'a, 'm> {
    module:  Option<&'m str>,
    /// In declaration order, each with the name its own type's members are
    /// filed under.
    fields:  Vec<(&'a str, Member<'m>, Option<&'a str>)>,
    methods: HashMap<&'a str, Member<'m>>,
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
    errors: Vec<NameError>,
}

/// Every use of a private field or method from outside its module.
pub(crate) fn check<'a>(program: &Program<'a>, ctx: &SemaContext, map: &SourceMap) -> Vec<NameError> {
    let mut check = Check { ctx, map, shapes: HashMap::new(), errors: Vec::new() };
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

    fn method(&mut self, owner: &'a str, m: &MethodDecl<'a>, public: bool) {
        let Some(module) = self.module(m.span) else { return };
        self.shapes
            .entry(owner)
            .or_default()
            .methods
            .insert(m.name, Member { public, module, span: m.span });
    }

    fn collect(&mut self, program: &Program<'a>) {
        // Methods of a trait implementation are as visible as the trait.
        let traits: HashMap<&str, bool> = program
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Trait(t) => Some((t.name, t.visibility == Visibility::Public || t.span.is_prelude())),
                _ => None,
            })
            .collect();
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
                                self.method(s.name, m, m.visibility == Visibility::Public);
                                continue;
                            }
                        };
                        let field = Member { public: visibility == Visibility::Public, module, span };
                        self.shapes.entry(s.name).or_default().fields.push((name, field, key_of_type(ty)));
                    }
                }
                Item::Impl(i) => {
                    let Some(owner) = key_of_type(i.target_type) else { continue };
                    let of_trait = i
                        .trait_path
                        .and_then(|p| p.last())
                        .map(|name| traits.get(name).copied().unwrap_or(true));
                    for m in i.methods {
                        self.method(owner, m, of_trait.unwrap_or(m.visibility == Visibility::Public));
                    }
                }
                Item::Extend(x) => {
                    let Some(owner) = key_of_type(x.target_type) else { continue };
                    for m in x.methods {
                        self.method(owner, m, m.visibility == Visibility::Public);
                    }
                }
                Item::Trait(t) => {
                    let public = traits.get(t.name).copied().unwrap_or(true);
                    for i in t.items {
                        if let TraitItem::DefaultMethod(m) = i {
                            self.method(t.name, m, public);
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

    fn member(&mut self, owner: &'a str, name: &str, at: Span) {
        let Some(shape) = self.shapes.get(owner) else { return };
        let found = shape
            .fields
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|(_, m, _)| *m)
            .or_else(|| shape.methods.get(name).copied());
        if let Some(member) = found {
            self.report(owner, name, member, at);
        }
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
                self.member(owner, f.field, at);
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
                    self.member(owner, f.field, value.span);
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
                    self.member(owner, field, e.span);
                }
            }
            ExprKind::OptionalChain { target, access } => {
                let name = match access {
                    OptionalAccess::Field(f) => f,
                    OptionalAccess::Method { name, .. } => name,
                };
                if let Some(owner) = self.key_of_receiver(target) {
                    self.member(owner, name, e.span);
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
