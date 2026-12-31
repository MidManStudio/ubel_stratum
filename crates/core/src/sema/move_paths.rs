// crates/core/src/sema/move_paths.rs
//! Move checking for free `@tier(low)` functions, by *place*: a local, or a field path under one (`h`, `h.data`).
//!
//! The rules are Rust's (D32, slice S4a; docs/LOW_DESIGN.md):
//!
//! * a struct that is not `@copy`, a `Unique<T>`, and an optional of either, move when used by value;
//! * moving `h.data` leaves `h.n` usable, but `h` as a whole is not usable until `h.data` gets a new value;
//! * assigning to a place gives it, and everything under it, a value again;
//! * nothing moves out through a reference or out of an element.
//!
//! What moves is decided at each use from the inferred type of that expression, so there is no list of tracked names.
//! Each statement is turned into reads, moves and writes of places in the order they happen, and a forward
//! may-analysis over `cfg` keeps the set of places that may have been moved out of.
//!
//! Not seen: the inside of a closure, and of an `if`, `match` or block used as a value.

use std::collections::{BTreeSet, HashSet, VecDeque};

use crate::ast::common::{AssignOp, BinOp, TierAnnotation};
use crate::ast::declarations::{FunctionDecl, MethodDecl, ParamKind, StructMember};
use crate::ast::expressions::{
    Arg, ArgKind, Expr, ExprKind, IfBranchBody, MatchArmBody, OptionalAccess,
};
use crate::ast::literals::{InterpolationPart, Literal};
use crate::ast::patterns::{
    DestructureElement, DestructurePattern, EnumPatternPayload, FieldPattern, Pattern, PatternKind,
};
use crate::ast::root::{Item, Program};
use crate::ast::statements::{BindingTarget, Stmt, StmtKind};
use crate::ast::visitor::{self, AstVisitor};
use crate::lexer::Span;
use crate::sema::cfg::{self, Cfg, Terminator};
use crate::sema::facts::for_each_top_expr;
use crate::sema::sema_context::SemaContext;
use crate::sema::symbol_table::DefKind;
use crate::sema::type_table::{SemaType, TypeId};

/// One broken rule. `sema::analyse` turns these into `errors::MoveError`.
#[derive(Debug, Clone)]
pub enum Violation {
    /// `place` may have been moved at `moved_span` and is used at `used_span`.
    Moved { place: String, moved_span: Span, used_span: Span, is_struct: bool },
    /// `place` is used as a whole after `part`, somewhere under it, was moved out.
    PartlyMoved { place: String, part: String, moved_span: Span, used_span: Span },
    /// A move-only value taken by value through a reference, or out of an element.
    NotOwned { place: String, element: bool, span: Span },
}

impl Violation {
    fn used_at(&self) -> Span {
        match self {
            Violation::Moved { used_span, .. } | Violation::PartlyMoved { used_span, .. } => *used_span,
            Violation::NotOwned { span, .. } => *span,
        }
    }
}

/// Runs move checking on every free `@tier(low)` function of a program that has been typed.
pub fn check_program<'ast>(program: &Program<'ast>, ctx: &SemaContext) -> Vec<Violation> {
    let user_methods = user_method_names(program);
    let copy_structs = copy_struct_names(program);
    let mut violations = Vec::new();
    for item in program.items {
        if let Item::Function(f) = item {
            if f.tier == TierAnnotation::Low {
                violations.extend(check_function(f, ctx, &copy_structs, &user_methods));
            }
        }
    }
    violations
}

/// The names of the structs whose values do not move: those marked `@copy` (which `copy_check` validates), the extern
/// types, which are plain handle values in every tier (D21, D31), and the prelude's `Hasher`. `Hash.hash` takes the
/// `Hasher` by value and its caller then calls `finish` on it, so it behaves as a handle.
fn copy_struct_names<'ast>(program: &Program<'ast>) -> HashSet<&'ast str> {
    let mut names = HashSet::new();
    for item in program.items {
        if let Item::Struct(s) = item {
            let handle = s.attributes.iter().any(|a| a.name == "copy" || a.name == "extern");
            if handle || (s.name == "Hasher" && s.span.is_prelude()) {
                names.insert(s.name);
            }
        }
    }
    names
}

/// Every instance-method name (first parameter a `self` form) declared in the program. A call to one borrows its
/// receiver. By name, not by type, so it can only miss a move, never reject a safe program.
fn user_method_names<'ast>(program: &Program<'ast>) -> HashSet<&'ast str> {
    fn add<'ast>(out: &mut HashSet<&'ast str>, m: &MethodDecl<'ast>) {
        let has_self = m.params.first().map(|p| {
            matches!(p.kind, ParamKind::SelfVal | ParamKind::SelfMut | ParamKind::SelfRef | ParamKind::SelfRefMut)
        });
        if has_self == Some(true) {
            out.insert(m.name);
        }
    }
    let mut names = HashSet::new();
    for item in program.items {
        match item {
            Item::Struct(s) => {
                for member in s.members.iter() {
                    if let StructMember::Method(m) = member {
                        add(&mut names, m);
                    }
                }
            }
            Item::Extend(x) => x.methods.iter().for_each(|m| add(&mut names, m)),
            Item::Impl(i) => i.methods.iter().for_each(|m| add(&mut names, m)),
            _ => {}
        }
    }
    names
}

// -- Places and events ----------------------------------------------------------------------------------------------------

/// A local, then the fields under it that are owned by it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Path<'ast> {
    base:   &'ast str,
    fields: Vec<&'ast str>,
}

impl<'ast> Path<'ast> {
    fn local(base: &'ast str) -> Self {
        Path { base, fields: Vec::new() }
    }

    /// Is this place `outer`, or part of it?
    fn within(&self, outer: &Path<'ast>) -> bool {
        self.base == outer.base && self.fields.starts_with(&outer.fields)
    }

    fn text(&self) -> String {
        let mut out = self.base.to_string();
        for f in &self.fields {
            out.push('.');
            out.push_str(f);
        }
        out
    }
}

/// A place expression as written.
struct Place<'ast> {
    /// The owned part: it stops at the first reference or index.
    path:    Path<'ast>,
    /// `Some(true)`: reaches an element. `Some(false)`: goes through a reference.
    through: Option<bool>,
    text:    String,
}

#[derive(Debug)]
enum Event<'ast> {
    Read { path: Path<'ast>, span: Span },
    Move { path: Path<'ast>, span: Span, site: usize },
    /// A new value for a place: an assignment, or a name being bound.
    Write { path: Path<'ast>, span: Span },
    NotOwned { place: String, element: bool, span: Span },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Value,
    Borrow,
}

// -- From statements to events --------------------------------------------------------------------------------------------

struct Walker<'c, 'ast> {
    ctx:          &'c SemaContext,
    copy_structs: &'c HashSet<&'ast str>,
    user_methods: &'c HashSet<&'ast str>,
    locals:       HashSet<&'ast str>,
    events:       Vec<Event<'ast>>,
    /// One for each `Move` event, at the index the event carries.
    sites:        Vec<Site<'ast>>,
}

impl<'c, 'ast> Walker<'c, 'ast> {
    fn sema_type(&self, ty: TypeId) -> Option<&SemaType> {
        // An expression that already failed to type has no table entry.
        if ty == TypeId::ERROR { None } else { Some(self.ctx.types.get(ty)) }
    }

    fn type_of(&self, e: &Expr<'ast>) -> Option<TypeId> {
        // By node, not by span: `h` and `h.data` share a span.
        self.ctx.node_type(e)
    }

    fn is_move_only(&self, ty: TypeId) -> bool {
        match self.sema_type(ty) {
            Some(SemaType::Unique(_)) => true,
            Some(SemaType::Optional(inner)) => self.is_move_only(*inner),
            Some(SemaType::Named { def, .. }) => {
                let d = self.ctx.symbols.lookup(*def);
                matches!(d.kind, DefKind::Struct { .. }) && !self.copy_structs.contains(d.name.as_str())
            }
            _ => false,
        }
    }

    fn is_unique(&self, ty: TypeId) -> bool {
        match self.sema_type(ty) {
            Some(SemaType::Unique(_)) => true,
            Some(SemaType::Optional(inner)) => self.is_unique(*inner),
            _ => false,
        }
    }

    fn is_reference(&self, ty: TypeId) -> bool {
        match self.sema_type(ty) {
            Some(SemaType::Optional(inner)) => self.is_reference(*inner),
            Some(SemaType::Reference { .. })
            | Some(SemaType::OwnedRef { .. })
            | Some(SemaType::ArenaRef { .. })
            | Some(SemaType::PoolRef { .. })
            | Some(SemaType::GcRef(_)) => true,
            _ => false,
        }
    }

    /// The place an expression names, if it names one. Index expressions are evaluated on the way.
    fn place(&mut self, e: &'ast Expr<'ast>) -> Option<Place<'ast>> {
        match &e.kind {
            ExprKind::Ident(name) if self.locals.contains(name) => {
                Some(Place { path: Path::local(name), through: None, text: name.to_string() })
            }
            ExprKind::Field { target, field } => {
                let mut p = self.place(target)?;
                self.step_through(&mut p, target);
                if p.through.is_none() {
                    p.path.fields.push(field);
                }
                p.text.push('.');
                p.text.push_str(field);
                Some(p)
            }
            ExprKind::Deref(target) => {
                let mut p = self.place(target)?;
                self.step_through(&mut p, target);
                p.text.insert(0, '*');
                Some(p)
            }
            ExprKind::Index { target, index } => {
                let mut p = self.place(target)?;
                self.step_through(&mut p, target);
                self.expr(index, Use::Value);
                p.through = p.through.or(Some(true));
                p.text.push_str("[..]");
                Some(p)
            }
            _ => None,
        }
    }

    /// A field or `*` of a reference leaves what the local owns.
    fn step_through(&self, p: &mut Place<'ast>, target: &'ast Expr<'ast>) {
        if self.type_of(target).is_some_and(|t| self.is_reference(t)) {
            p.through = p.through.or(Some(false));
        }
    }

    fn access(&mut self, e: &'ast Expr<'ast>, p: Place<'ast>, how: Use) {
        let moved = self.type_of(e).filter(|t| how == Use::Value && self.is_move_only(*t));
        match (moved, p.through) {
            (Some(ty), None) => {
                let is_unique = self.is_unique(ty);
                self.events.push(Event::Move { path: p.path.clone(), span: e.span, site: self.sites.len() });
                self.sites.push(Site { path: p.path, span: e.span, is_unique });
            }
            (Some(_), Some(element)) => {
                self.events.push(Event::Read { path: p.path, span: e.span });
                self.events.push(Event::NotOwned { place: p.text, element, span: e.span });
            }
            (None, _) => self.events.push(Event::Read { path: p.path, span: e.span }),
        }
    }

    fn expr(&mut self, e: &'ast Expr<'ast>, how: Use) {
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Deref(_) | ExprKind::Index { .. } => {
                if let Some(p) = self.place(e) {
                    self.access(e, p, how);
                    return;
                }
                // A part of a temporary, or a name that is not a local.
                match &e.kind {
                    ExprKind::Field { target, .. } | ExprKind::Deref(target) => self.expr(target, Use::Borrow),
                    ExprKind::Index { target, index } => {
                        self.expr(target, Use::Borrow);
                        self.expr(index, Use::Value);
                    }
                    _ => {}
                }
            }
            ExprKind::Borrow { place, .. } => self.expr(place, Use::Borrow),
            ExprKind::Assign { op, target, value } => {
                self.expr(value, Use::Value);
                if !matches!(op, AssignOp::Assign) {
                    self.expr(target, Use::Borrow);
                }
                self.assign(target);
            }
            // Comparing and formatting borrow, as in Rust.
            ExprKind::BinOp { op: BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, lhs, rhs } => {
                self.expr(lhs, Use::Borrow);
                self.expr(rhs, Use::Borrow);
            }
            // Formatting borrows. The shared visitor does not go into a string's holes.
            ExprKind::Lit(Literal::InterpolatedStr(parts) | Literal::InterpolatedVerbatimStr(parts)) => {
                for part in parts.iter() {
                    if let InterpolationPart::Expr { expr, .. } = part {
                        self.expr(expr, Use::Borrow);
                    }
                }
            }
            ExprKind::Call { callee, args } => self.call(callee, args),
            ExprKind::OptionalChain { target, access } => {
                self.expr(target, Use::Borrow);
                if let OptionalAccess::Method { args, .. } = access {
                    self.args(args, Use::Value);
                }
            }
            ExprKind::Lambda(_) | ExprKind::Block(_) | ExprKind::Unsafe(_) | ExprKind::If(_) | ExprKind::Match(_) => {}
            _ => visitor::walk_expr(self, e),
        }
    }

    fn args(&mut self, args: &'ast [Arg<'ast>], how: Use) {
        for a in args {
            match &a.kind {
                ArgKind::Positional(value) => self.expr(value, how),
                ArgKind::Named { value, .. } => self.expr(value, how),
            }
        }
    }

    fn call(&mut self, callee: &'ast Expr<'ast>, args: &'ast [Arg<'ast>]) {
        match &callee.kind {
            // The printing builtins borrow their arguments, as `println!` does.
            ExprKind::Ident("println" | "print" | "eprintln" | "eprint") => {
                self.args(args, Use::Borrow);
                return;
            }
            ExprKind::Field { target, field } => {
                // `get` and `set` borrow, as do the other builtin and user methods. Anything else on a `Unique`
                // (`take`) consumes it.
                let consumes = !matches!(*field, "get" | "set")
                    && !crate::builtins::instance::is_builtin_instance_method_name(field)
                    && !self.user_methods.contains(field)
                    && self.type_of(target).is_some_and(|t| matches!(self.sema_type(t), Some(SemaType::Unique(_))));
                if !consumes {
                    if let Some(p) = self.place(target) {
                        let path = p.path.clone();
                        self.access(target, p, Use::Borrow);
                        self.lent_args(args);
                        // The receiver stays borrowed while the arguments are evaluated, so they may not move it.
                        self.events.push(Event::Read { path, span: target.span });
                        return;
                    }
                }
                self.expr(target, if consumes { Use::Value } else { Use::Borrow });
            }
            _ => self.expr(callee, Use::Borrow),
        }
        self.lent_args(args);
    }

    /// The arguments of a call. What one lends with `&` stays lent until the call runs, so no other may move it.
    fn lent_args(&mut self, args: &'ast [Arg<'ast>]) {
        self.args(args, Use::Value);
        for a in args {
            let (ArgKind::Positional(value) | ArgKind::Named { value, .. }) = &a.kind;
            if let ExprKind::Borrow { place, .. } = &value.kind {
                if let Some(path) = self.named_path(place) {
                    self.events.push(Event::Read { path, span: value.span });
                }
            }
        }
    }

    /// The path a chain of names and fields spells, without evaluating anything.
    fn named_path(&self, e: &'ast Expr<'ast>) -> Option<Path<'ast>> {
        match &e.kind {
            ExprKind::Ident(name) if self.locals.contains(name) => Some(Path::local(name)),
            ExprKind::Field { target, field } => {
                let mut path = self.named_path(target)?;
                path.fields.push(field);
                Some(path)
            }
            _ => None,
        }
    }

    fn assign(&mut self, target: &'ast Expr<'ast>) {
        match self.place(target) {
            // Written through, or into an element: the owner must still have its value.
            Some(p) if p.through.is_some() || matches!(target.kind, ExprKind::Deref(_)) => {
                self.events.push(Event::Read { path: p.path, span: target.span })
            }
            Some(p) => self.events.push(Event::Write { path: p.path, span: target.span }),
            None => self.expr(target, Use::Borrow),
        }
    }

    fn bind(&mut self, name: &'ast str, span: Span) {
        self.events.push(Event::Write { path: Path::local(name), span });
    }

    fn take_events(&mut self, into: &mut Vec<(usize, Event<'ast>)>, stmt_index: usize) {
        into.extend(self.events.drain(..).map(|e| (stmt_index, e)));
    }
}

impl<'c, 'ast> AstVisitor<'ast> for Walker<'c, 'ast> {
    fn visit_expr(&mut self, e: &'ast Expr<'ast>) {
        self.expr(e, Use::Value);
    }
}

// -- Names bound by statements and patterns --------------------------------------------------------------------------------

fn field_pattern_names<'ast>(fields: &'ast [FieldPattern<'ast>], out: &mut Vec<&'ast str>) {
    for f in fields {
        match &f.pattern {
            Some(p) => pattern_names(p, out),
            None => out.push(f.field),
        }
    }
}

fn pattern_names<'ast>(p: &Pattern<'ast>, out: &mut Vec<&'ast str>) {
    match p.kind {
        PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Range { .. } => {}
        PatternKind::Ident { name, .. } => out.push(name),
        PatternKind::Tuple(ps) | PatternKind::Or(ps) => ps.iter().for_each(|p| pattern_names(p, out)),
        PatternKind::Array { elements, rest } => {
            elements.iter().for_each(|p| pattern_names(p, out));
            out.extend(rest.flatten());
        }
        PatternKind::Struct { fields, .. } | PatternKind::Extract(fields) => field_pattern_names(fields, out),
        PatternKind::Enum { payload, .. } => match payload {
            EnumPatternPayload::None => {}
            EnumPatternPayload::Tuple(ps) => ps.iter().for_each(|p| pattern_names(p, out)),
            EnumPatternPayload::Struct(fields) => field_pattern_names(fields, out),
        },
    }
}

fn element_names<'ast>(elements: &'ast [DestructureElement<'ast>], out: &mut Vec<&'ast str>) {
    for e in elements {
        match e {
            DestructureElement::Ident(name) => out.push(*name),
            DestructureElement::Wildcard => {}
            DestructureElement::Nested(p) => destructure_names(p, out),
        }
    }
}

fn destructure_names<'ast>(p: &DestructurePattern<'ast>, out: &mut Vec<&'ast str>) {
    match p {
        DestructurePattern::Ident(name) => out.push(*name),
        DestructurePattern::Tuple(t) => element_names(t.elements, out),
        DestructurePattern::Array(a) => {
            element_names(a.elements, out);
            out.extend(a.rest.flatten());
        }
        DestructurePattern::Struct(s) => {
            for f in s.fields {
                match &f.pattern {
                    Some(p) => destructure_names(p, out),
                    None => out.push(f.field),
                }
            }
        }
    }
}

fn target_names<'ast>(binding: &BindingTarget<'ast>, out: &mut Vec<&'ast str>) {
    match binding {
        BindingTarget::Ident(name) => out.push(*name),
        BindingTarget::Destructure(p) => destructure_names(p, out),
    }
}

/// The names one statement binds in this function's body.
fn stmt_names<'ast>(stmt: &'ast Stmt<'ast>, out: &mut Vec<&'ast str>) {
    match &stmt.kind {
        StmtKind::Let { binding, .. } | StmtKind::For { binding, .. } => target_names(binding, out),
        StmtKind::Extract { pattern, .. } => destructure_names(pattern, out),
        StmtKind::Using { bindings, .. } => out.extend(bindings.iter().map(|b| b.name)),
        StmtKind::Match { arms, .. } => arms.iter().for_each(|a| pattern_names(&a.pattern, out)),
        _ => {}
    }
}

/// The events of each block, in evaluation order, each with the statement it belongs to.
fn block_events<'ast>(walker: &mut Walker<'_, 'ast>, graph: &Cfg<'ast>) -> Vec<Vec<(usize, Event<'ast>)>> {
    let mut events: Vec<Vec<(usize, Event<'ast>)>> = graph.blocks.iter().map(|_| Vec::new()).collect();

    // Blocks are walked in the order the builder made them, so what is put into a later block here (a loop condition,
    // a match arm's pattern) comes before that block's own statements.
    for (b, block) in graph.blocks.iter().enumerate() {
        for (i, stmt) in block.stmts.iter().enumerate() {
            match &stmt.kind {
                // The builder leaves a loop's header empty, but the condition runs there, on every turn.
                StmtKind::While { condition, .. } => {
                    if let Terminator::Goto(header) = block.terminator {
                        walker.expr(condition, Use::Value);
                        walker.take_events(&mut events[header.0 as usize], i);
                    }
                }
                StmtKind::For { binding, iter, .. } => {
                    walker.expr(iter, Use::Value);
                    walker.take_events(&mut events[b], i);
                    if let Terminator::Goto(header) = block.terminator {
                        let mut names = Vec::new();
                        target_names(binding, &mut names);
                        names.into_iter().for_each(|n| walker.bind(n, stmt.span));
                        walker.take_events(&mut events[header.0 as usize], i);
                    }
                }
                StmtKind::If(if_expr) => {
                    for_each_top_expr(stmt, &mut |e| walker.expr(e, Use::Value));
                    walker.take_events(&mut events[b], i);
                    // A branch written as a bare expression has no statements in its block.
                    if let Terminator::Branch(targets) = &block.terminator {
                        let bodies = std::iter::once(&if_expr.then_body)
                            .chain(if_expr.elif_branches.iter().map(|elif| &elif.body))
                            .chain(if_expr.else_body.iter());
                        for (body, target) in bodies.zip(targets) {
                            if let IfBranchBody::Expr(e) = body {
                                walker.expr(e, Use::Value);
                                walker.take_events(&mut events[target.0 as usize], i);
                            }
                        }
                    }
                }
                StmtKind::Match { scrutinee, arms } => {
                    // As in Rust, matching a place only moves it if an arm binds something.
                    let binds = arms.iter().any(|a| {
                        let mut names = Vec::new();
                        pattern_names(&a.pattern, &mut names);
                        !names.is_empty()
                    });
                    walker.expr(scrutinee, if binds { Use::Value } else { Use::Borrow });
                    walker.take_events(&mut events[b], i);
                    if let Terminator::Branch(targets) = &block.terminator {
                        for (arm, target) in arms.iter().zip(targets) {
                            let mut names = Vec::new();
                            pattern_names(&arm.pattern, &mut names);
                            names.into_iter().for_each(|n| walker.bind(n, arm.span));
                            if let Some(guard) = arm.guard {
                                walker.expr(guard, Use::Value);
                            }
                            if let MatchArmBody::Expr(e) = arm.body {
                                walker.expr(e, Use::Value);
                            }
                            walker.take_events(&mut events[target.0 as usize], i);
                        }
                    }
                }
                _ => {
                    for_each_top_expr(stmt, &mut |e| walker.expr(e, Use::Value));
                    let mut names = Vec::new();
                    stmt_names(stmt, &mut names);
                    names.into_iter().for_each(|n| walker.bind(n, stmt.span));
                    walker.take_events(&mut events[b], i);
                }
            }
        }
    }
    events
}

// -- The analysis ----------------------------------------------------------------------------------------------------------

struct Site<'ast> {
    path:      Path<'ast>,
    span:      Span,
    is_unique: bool,
}

/// The sites whose places may have been moved out of at a point.
type Moved = BTreeSet<usize>;

/// Applies one event to the state. Returns the rule it breaks there, if any.
fn step<'ast>(event: &Event<'ast>, sites: &[Site<'ast>], moved: &mut Moved) -> Option<Violation> {
    match event {
        Event::Read { path, span } => conflict(path, *span, sites, moved),
        Event::Move { path, span, site, .. } => {
            let found = conflict(path, *span, sites, moved);
            moved.insert(*site);
            found
        }
        Event::Write { path, span } => {
            // Assigning into something that has been moved away.
            let found = moved
                .iter()
                .map(|&m| &sites[m])
                .find(|s| path.within(&s.path) && path.fields.len() > s.path.fields.len())
                .map(|s| moved_violation(s, *span));
            moved.retain(|&m| !sites[m].path.within(path));
            found
        }
        Event::NotOwned { place, element, span } => {
            Some(Violation::NotOwned { place: place.clone(), element: *element, span: *span })
        }
    }
}

fn moved_violation(site: &Site<'_>, used_span: Span) -> Violation {
    Violation::Moved { place: site.path.text(), moved_span: site.span, used_span, is_struct: !site.is_unique }
}

/// Using `path` needs it, everything above it and everything under it to still be there.
fn conflict<'ast>(path: &Path<'ast>, used_span: Span, sites: &[Site<'ast>], moved: &Moved) -> Option<Violation> {
    let earliest = |wanted: &dyn Fn(&Site<'ast>) -> bool| {
        moved.iter().map(|&m| &sites[m]).filter(|&s| wanted(s)).min_by_key(|s| s.span.start)
    };
    if let Some(site) = earliest(&|s| path.within(&s.path)) {
        return Some(moved_violation(site, used_span));
    }
    earliest(&|s| s.path.within(path)).map(|site| Violation::PartlyMoved {
        place: path.text(),
        part: site.path.text(),
        moved_span: site.span,
        used_span,
    })
}

fn check_function<'ast>(
    f:            &'ast FunctionDecl<'ast>,
    ctx:          &SemaContext,
    copy_structs: &HashSet<&'ast str>,
    user_methods: &HashSet<&'ast str>,
) -> Vec<Violation> {
    let graph = cfg::build(f);

    let mut locals = HashSet::new();
    for p in f.params {
        if let ParamKind::Named { name, .. } = p.kind {
            locals.insert(name);
        }
    }
    for block in &graph.blocks {
        for stmt in &block.stmts {
            let mut names = Vec::new();
            stmt_names(stmt, &mut names);
            locals.extend(names);
        }
    }

    let mut walker = Walker {
        ctx,
        copy_structs,
        user_methods,
        locals,
        events: Vec::new(),
        sites: Vec::new(),
    };
    let events = block_events(&mut walker, &graph);

    let sites = walker.sites;

    let count = graph.blocks.len();
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut predecessors: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (b, block) in graph.blocks.iter().enumerate() {
        let targets = match &block.terminator {
            Terminator::Goto(t) => vec![*t],
            Terminator::Branch(ts) => ts.clone(),
            Terminator::Return | Terminator::Unreachable => Vec::new(),
        };
        for t in targets {
            successors[b].push(t.0 as usize);
            predecessors[t.0 as usize].push(b);
        }
    }

    // What leaves each block, to a fixed point.
    let mut leaving: Vec<Moved> = vec![Moved::new(); count];
    let entering = |b: usize, leaving: &[Moved]| -> Moved {
        predecessors[b].iter().flat_map(|&p| leaving[p].iter().copied()).collect()
    };
    let mut work: VecDeque<usize> = (0..count).collect();
    while let Some(b) = work.pop_front() {
        let mut moved = entering(b, &leaving);
        for (_, event) in &events[b] {
            step(event, &sites, &mut moved);
        }
        if moved != leaving[b] {
            leaving[b] = moved;
            work.extend(successors[b].iter().copied());
        }
    }

    // Report once per local per statement.
    let mut violations = Vec::new();
    let mut reported: HashSet<(usize, usize, &str)> = HashSet::new();
    for b in 0..count {
        let mut moved = entering(b, &leaving);
        for (stmt_index, event) in &events[b] {
            let Some(found) = step(event, &sites, &mut moved) else { continue };
            let base = match event {
                Event::Read { path, .. } | Event::Move { path, .. } | Event::Write { path, .. } => path.base,
                Event::NotOwned { .. } => "",
            };
            if base.is_empty() || reported.insert((b, *stmt_index, base)) {
                violations.push(found);
            }
        }
    }
    violations.sort_by_key(|v| v.used_at().start);
    violations
}
