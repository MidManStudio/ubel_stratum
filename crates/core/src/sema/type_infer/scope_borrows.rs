// src/sema/type_infer/scope_borrows.rs
//! The borrows of a `Task.scope()` block (docs/ASYNC_SYNC_DESIGN.md, AS6).
//!
//! `s.spawn(work(&x))` lends `x` to a task for as long as the task may run, which is until the block of
//! the scope ends: the end of the block waits for every task. So the loan is a region of the source,
//! from the spawn to the closing brace, and a checker that reads the block in order is enough. It does
//! not need the control-flow graph of the LOW borrow checker, and it runs in every tier.
//!
//! Inside the block, after the spawn, a place that starts at the borrowed name may not be written to
//! (`x = ..`, `x.n = ..`, `x[i] = ..`, `x += ..`) or borrowed mutably (`&mut x`): the task may still be
//! reading it (`TYPE-157`). A spawn inside a loop lends from the start of the loop, because the write
//! that comes before the spawn in the text runs again after it, while the task of the last turn is still
//! reading. A shared borrow never conflicts with another shared borrow or with a read.
//!
//! What is not seen: a call that changes `x` through a method (`x.push(1)`), and a change made after
//! the block. A borrow goes into a task only where the task is built (`s.spawn(work(&x))`): a task that
//! was built earlier and carries a borrow (`let t = work(&x)`, then `s.spawn(t)`) is refused by the
//! `Send` check (`TYPE-147`), so every loan is written inside the arguments of a spawn.

use crate::ast::visitor::{walk_expr, walk_stmt, AstVisitor};

use super::*;

/// A shared borrow written inside the arguments of an `s.spawn(..)`.
struct Loan {
    def:  DefId,
    /// Where it starts to hold, as a byte offset into the source.
    from: usize,
}

/// A write to a place, or a mutable borrow of one.
struct Access {
    def:    DefId,
    action: &'static str,
    place:  String,
    span:   Span,
}

struct Collector<'c, 'ast> {
    scope:       &'ast str,
    resolve:     &'c dyn Fn(Span) -> Option<DefId>,
    loops:       Vec<Span>,
    loans:       Vec<Loan>,
    accesses:    Vec<Access>,
    /// The arguments of every `s.spawn(..)`: what is written in them is not a change by the block.
    spawn_args:  Vec<Span>,
}

/// The name a place starts at, and the place as written.
fn place_root<'ast>(e: &'ast Expr<'ast>) -> Option<(&'ast Expr<'ast>, String)> {
    match &e.kind {
        ExprKind::Ident(n) => Some((e, n.to_string())),
        ExprKind::Field { target, field } => {
            place_root(target).map(|(root, text)| (root, format!("{text}.{field}")))
        }
        ExprKind::Index { target, .. } => place_root(target).map(|(root, text)| (root, format!("{text}[..]"))),
        ExprKind::Deref(inner) => place_root(inner).map(|(root, text)| (root, format!("*{text}"))),
        _ => None,
    }
}

/// Collects the shared borrows written below one expression.
struct BorrowFinder<'c, 'ast> {
    resolve: &'c dyn Fn(Span) -> Option<DefId>,
    found:   Vec<DefId>,
    marker:  std::marker::PhantomData<&'ast ()>,
}

impl<'c, 'ast> AstVisitor<'ast> for BorrowFinder<'c, 'ast> {
    fn visit_expr(&mut self, e: &'ast Expr<'ast>) {
        if let ExprKind::Borrow { mutable: false, place } = &e.kind {
            if let Some((root, _)) = place_root(place) {
                if let Some(def) = (self.resolve)(root.span) {
                    self.found.push(def);
                }
            }
        }
        walk_expr(self, e);
    }
}

impl<'c, 'ast> AstVisitor<'ast> for Collector<'c, 'ast> {
    fn visit_stmt(&mut self, s: &'ast Stmt<'ast>) {
        let is_loop = matches!(s.kind, StmtKind::For { .. } | StmtKind::While { .. } | StmtKind::Loop(_));
        if is_loop { self.loops.push(s.span); }
        walk_stmt(self, s);
        if is_loop { self.loops.pop(); }
    }

    fn visit_expr(&mut self, e: &'ast Expr<'ast>) {
        match &e.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { target, field } = &callee.kind {
                    if *field == "spawn" && matches!(&target.kind, ExprKind::Ident(n) if *n == self.scope) {
                        // The end of a span takes in the white space after the expression, so the loan
                        // starts where the call starts: nothing that begins later and is not one of its
                        // arguments is the call itself.
                        let from = match self.loops.first() {
                            Some(l) => l.start,
                            None    => e.span.start,
                        };
                        let mut finder = BorrowFinder { resolve: self.resolve, found: Vec::new(), marker: std::marker::PhantomData };
                        for a in args.iter() {
                            let value = match &a.kind {
                                ArgKind::Positional(v)       => *v,
                                ArgKind::Named { value, .. } => *value,
                            };
                            finder.visit_expr(value);
                            self.spawn_args.push(value.span);
                        }
                        for def in finder.found {
                            self.loans.push(Loan { def, from });
                        }
                    }
                }
            }
            ExprKind::Assign { target, .. } => {
                if let Some((root, text)) = place_root(target) {
                    if let Some(def) = (self.resolve)(root.span) {
                        self.accesses.push(Access { def, action: "write to", place: text, span: e.span });
                    }
                }
            }
            ExprKind::Borrow { mutable: true, place } => {
                if let Some((root, text)) = place_root(place) {
                    if let Some(def) = (self.resolve)(root.span) {
                        self.accesses.push(Access { def, action: "mutably borrow", place: text, span: e.span });
                    }
                }
            }
            _ => {}
        }
        walk_expr(self, e);
    }
}

impl<'a> InferCtx<'a> {
    /// The block of `using let <scope> = Task.scope() { body }`: no place that a task of the scope
    /// borrows is written to or borrowed mutably until the block ends.
    pub(super) fn check_scope_borrows<'ast>(&mut self, scope: &'ast str, body: &'ast Block<'ast>) {
        let resolutions = &self.ctx.resolutions;
        let resolve = |span: Span| resolutions.get(span);
        let mut c = Collector {
            scope,
            resolve:     &resolve,
            loops:       Vec::new(),
            loans:       Vec::new(),
            accesses:    Vec::new(),
            spawn_args:  Vec::new(),
        };
        c.visit_block(body);
        if c.loans.is_empty() { return; }

        let mut errors: Vec<TypeError> = Vec::new();
        for a in &c.accesses {
            // What the spawn itself writes in its arguments is not a change of the block.
            if c.spawn_args.iter().any(|s| a.span.start >= s.start && a.span.start < s.end) { continue; }
            if c.loans.iter().any(|l| l.def == a.def && a.span.start >= l.from) {
                errors.push(TypeError::ScopeBorrowConflict {
                    action: a.action.to_string(),
                    place:  a.place.clone(),
                    span:   a.span,
                });
            }
        }
        for e in errors {
            self.errors.add_type_error(e);
        }
    }
}
