// src/sema/type_infer/task_send.rs
//! `Task.spawn` takes a task that is `Send` and nothing else (docs/ASYNC_SYNC_DESIGN.md, AS4b).
//!
//! Whether a task is `Send` is settled where it is built and checked where it is spawned. An
//! async call builds a task from its receiver and its arguments, an `async { }` block from the
//! locals it mentions that were declared outside it, and the task gives back a result: every one
//! of those crosses to the worker, so every one has to be `Send`. A task that is only awaited
//! needs none of it. The type of a task does not change (`Task<T>`); what is known about a task
//! follows the expression that built it:
//!
//! - the call or the block itself: `Task.spawn(fetch(url))`,
//! - an immutable local bound to one: `let t = fetch(url)`, then `Task.spawn(t)`,
//! - an `if`, a `match` or a block whose every branch is one of these.
//!
//! A task that came through a function return, a parameter, a field or a collection is not
//! known to be `Send`, and is refused with that reason. A function that is declared in the
//! program has a type of its own (`SemaType::Function { declared: true, .. }`) and is `Send`; a
//! closure, or a function held in a parameter or a mutable variable, is not.

use super::*;

/// What goes into a task when an async call or an `async { }` block builds it, read when the task
/// is spawned, when the types of its parts are as resolved as they will be.
pub(super) struct TaskParts {
    /// Who built it, as the diagnostic names it: `` `fetch` `` or ``the `async` block``.
    pub(super) what:   String,
    /// The values that cross to the worker, each with the words that name it.
    pub(super) inputs: Vec<(String, TypeId)>,
    /// What the task gives back, which crosses to whoever awaits it.
    pub(super) result: TypeId,
}

/// An `async { }` block being inferred, and the outer locals it has mentioned so far.
pub(super) struct CaptureFrame {
    span:  Span,
    defs:  Vec<DefId>,
    items: Vec<(String, TypeId)>,
}

const NOT_BUILT_HERE: &str = "this task is not known to be `Send`: it was not built by an async call or an `async` block in this function, or it came through a parameter, a field or a collection";

fn block_tail<'ast>(b: &Block<'ast>) -> Option<&'ast Expr<'ast>> {
    match b.stmts.last().map(|s| &s.kind) {
        Some(StmtKind::Expr(e)) => Some(*e),
        _ => None,
    }
}

fn branch_tail<'ast>(body: &IfBranchBody<'ast>) -> Option<&'ast Expr<'ast>> {
    match body {
        IfBranchBody::Block(b) => block_tail(b),
        IfBranchBody::Expr(e)  => Some(*e),
    }
}

impl<'a> InferCtx<'a> {
    // ── Function values ──────────────────────────────────────────

    /// The same function type, not declared. A declared function that a variable, a generic
    /// argument or a mutable binding takes up could be replaced by a closure later, so what
    /// they hold is the general function type.
    pub(super) fn erase_declared(&mut self, ty: TypeId) -> TypeId {
        let applied = self.apply(ty);
        let SemaType::Function { params, return_type, is_fallible, generic_arity, declared: true } =
            self.ctx.types.get(applied).clone() else { return ty; };
        let erased = self.ctx.types.insert(SemaType::Function {
            params, return_type, is_fallible, generic_arity, declared: false,
        });
        if let Some(d) = self.fn_type_defs.get(&applied).copied() { self.fn_type_defs.insert(erased, d); }
        if self.async_fn_types.contains(&applied) { self.async_fn_types.insert(erased); }
        erased
    }

    /// Where two values meet and either could be the result (the branches of an `if`, the arms of
    /// a `match`, the elements of an array), a declared function and a closure give the general
    /// function type. Anything else keeps the type of `keep`.
    pub(super) fn fn_join(&mut self, keep: TypeId, other: TypeId) -> TypeId {
        let k = self.apply(keep);
        let o = self.apply(other);
        let k_declared = matches!(self.ctx.types.get(k), SemaType::Function { declared: true, .. });
        let o_general  = matches!(self.ctx.types.get(o), SemaType::Function { declared: false, .. });
        if k_declared && o_general { other } else { keep }
    }

    // ── What an `async { }` block takes ──────────────────────────

    pub(super) fn begin_capture(&mut self, span: Span) {
        self.capture_frames.push(CaptureFrame { span, defs: Vec::new(), items: Vec::new() });
    }

    /// Ends the innermost `async { }` block and records what it takes: the locals it mentions
    /// that were declared outside it, and `self`.
    pub(super) fn end_capture(&mut self, span: Span, result: TypeId) {
        let Some(frame) = self.capture_frames.pop() else { return; };
        let inputs = frame.items.into_iter()
            .map(|(name, ty)| (format!("the captured `{}`", name), ty))
            .collect();
        self.task_parts.insert(span, TaskParts { what: "the `async` block".to_string(), inputs, result });
    }

    /// A name that was just read: a local or a parameter that every open `async { }` block
    /// around it did not declare is taken by that block.
    pub(super) fn note_capture(&mut self, def_id: DefId, name: &str, ty: TypeId) {
        if self.capture_frames.is_empty() { return; }
        let def = self.ctx.symbols.lookup(def_id);
        let local = matches!(def.kind, DefKind::Local { .. } | DefKind::Param { .. });
        let at = def.defined_at;
        if !local { return; }
        for frame in self.capture_frames.iter_mut() {
            let inside = at.start >= frame.span.start && at.end <= frame.span.end;
            if !inside && !frame.defs.contains(&def_id) {
                frame.defs.push(def_id);
                frame.items.push((name.to_string(), ty));
            }
        }
    }

    pub(super) fn note_self_capture(&mut self, ty: TypeId) {
        for frame in self.capture_frames.iter_mut() {
            if !frame.items.iter().any(|(n, _)| n == "self") {
                frame.items.push(("self".to_string(), ty));
            }
        }
    }

    // ── What an async call takes ─────────────────────────────────

    /// A name in front of a `.` is a value (and so a receiver) unless it names a type.
    fn is_value_expr(&self, e: &Expr<'_>) -> bool {
        match &e.kind {
            ExprKind::Ident(_) => match self.ctx.resolutions.get(e.span) {
                Some(d) => matches!(
                    self.ctx.symbols.lookup(d).kind,
                    DefKind::Local { .. } | DefKind::Param { .. } | DefKind::Const | DefKind::Static),
                None => false,
            },
            _ => true,
        }
    }

    /// Whether `callee` is an async function, or an async method of the type its receiver has (or
    /// of the type it names, for a call that has no receiver).
    fn is_async_callee(&mut self, callee: &Expr<'_>) -> bool {
        // An async method of a trait, called through a bound or a `dyn` (AS7).
        if self.async_trait_calls.contains(&callee.span) { return true; }
        if let Some(t) = self.ctx.expr_type(callee.span) {
            let t = self.apply(t);
            if self.async_fn_types.contains(&t) { return true; }
        }
        let ExprKind::Field { target, field } = &callee.kind else { return false; };
        let def = match self.ctx.expr_type(target.span) {
            Some(t) => {
                let t = self.apply(t);
                let t = self.peel_wrappers(t);
                match self.ctx.types.get(t) { SemaType::Named { def, .. } => Some(*def), _ => None }
            }
            None => match &target.kind {
                ExprKind::Ident(_) => self.ctx.resolutions.get(target.span),
                _ => None,
            },
        };
        def.is_some_and(|d| self.async_methods.contains(&(d, field.to_string())))
    }

    /// Called for every expression once it has a type: a call of an async function or method
    /// builds a task, and what goes into it is the receiver and the arguments.
    pub(super) fn note_task_creation<'ast>(&mut self, expr: &Expr<'ast>, ty: TypeId) {
        let ExprKind::Call { callee, args } = &expr.kind else { return; };
        if !self.is_async_callee(callee) { return; }
        let result_ty = self.apply(ty);
        let SemaType::Task(result) = self.ctx.types.get(result_ty).clone() else { return; };

        let name = match &callee.kind {
            ExprKind::Ident(n)        => n.to_string(),
            ExprKind::Field { field, .. } => field.to_string(),
            _                         => "the function".to_string(),
        };
        let mut inputs: Vec<(String, TypeId)> = Vec::with_capacity(args.len() + 1);
        if let ExprKind::Field { target, .. } = &callee.kind {
            if self.is_value_expr(target) {
                if let Some(t) = self.ctx.expr_type(target.span) {
                    inputs.push((format!("the receiver of `{}`", name), t));
                }
            }
        }
        for (i, arg) in args.iter().enumerate() {
            let e = match &arg.kind {
                ArgKind::Positional(e)       => *e,
                ArgKind::Named { value, .. } => *value,
            };
            if let Some(t) = self.ctx.expr_type(e.span) {
                inputs.push((format!("argument {} of `{}`", i + 1, name), t));
            }
        }
        self.task_parts.insert(expr.span, TaskParts { what: format!("`{}`", name), inputs, result });
    }

    // ── Where a task came from ───────────────────────────────────

    /// The expressions that built the task `expr` stands for, or why that is not known.
    fn task_origins_of<'ast>(&mut self, expr: &Expr<'ast>) -> Result<Vec<Span>, String> {
        match &expr.kind {
            ExprKind::Call { .. } | ExprKind::Lambda(_) => {
                if self.task_parts.contains_key(&expr.span) { Ok(vec![expr.span]) }
                else { Err(NOT_BUILT_HERE.to_string()) }
            }
            ExprKind::Ident(name) => {
                let def = self.ctx.resolutions.get(expr.span);
                match def.and_then(|d| self.task_origins.get(&d)) {
                    Some(origins) => Ok(origins.clone()),
                    None => Err(format!(
                        "the task `{}` is not known to be `Send`: it is not an immutable `let` of an async call or an `async` block in this function",
                        name)),
                }
            }
            ExprKind::Block(b) | ExprKind::Unsafe(b) => match block_tail(b) {
                Some(e) => self.task_origins_of(e),
                None    => Err(NOT_BUILT_HERE.to_string()),
            },
            ExprKind::If(node) => {
                let Some(else_body) = &node.else_body else { return Err(NOT_BUILT_HERE.to_string()); };
                let mut all = Vec::new();
                let mut bodies: Vec<IfBranchBody<'ast>> = vec![node.then_body];
                bodies.extend(node.elif_branches.iter().map(|b| b.body));
                bodies.push(*else_body);
                for body in bodies {
                    let Some(tail) = branch_tail(&body) else { return Err(NOT_BUILT_HERE.to_string()); };
                    all.extend(self.task_origins_of(tail)?);
                }
                Ok(all)
            }
            ExprKind::Match(m) => {
                let mut all = Vec::new();
                for arm in m.arms.iter() {
                    let tail = match &arm.body {
                        MatchArmBody::Expr(e)  => Some(*e),
                        MatchArmBody::Block(b) => block_tail(b),
                    };
                    let Some(tail) = tail else { return Err(NOT_BUILT_HERE.to_string()); };
                    all.extend(self.task_origins_of(tail)?);
                }
                if all.is_empty() { Err(NOT_BUILT_HERE.to_string()) } else { Ok(all) }
            }
            _ => Err(NOT_BUILT_HERE.to_string()),
        }
    }

    /// A local was just bound to `value`. An immutable one remembers the tasks that built the
    /// value; a mutable one cannot, and gives up the declared flag of a function type, because a
    /// closure can be assigned to it later. Returns the type the local takes.
    pub(super) fn note_local_binding<'ast>(&mut self, span: Span, value: &Expr<'ast>, ty: TypeId) -> TypeId {
        let Some(def_id) = self.ctx.resolutions.get(span) else { return ty; };
        let mutable = match &self.ctx.symbols.lookup(def_id).kind {
            DefKind::Local { mutable } => *mutable,
            _ => return ty,
        };
        if mutable { return self.erase_declared(ty); }
        if let Ok(origins) = self.task_origins_of(value) {
            self.task_origins.insert(def_id, origins);
        }
        ty
    }

    // ── The check ────────────────────────────────────────────────

    /// `Task.spawn(arg)`: every value that goes into the task, and its result, has to be `Send`.
    pub(super) fn check_spawn_send<'ast>(&mut self, arg: &Expr<'ast>, span: Span) {
        // A program that declares its own `Send` took the name over: there is no marker to ask.
        if !self.marker_defs.contains_key("Send") { return; }
        self.send_via_bound = false;
        let problem = match self.task_origins_of(arg) {
            Err(why)     => Some(why),
            Ok(origins)  => self.first_not_send(&origins),
        };
        if let Some(reason) = problem {
            let bound = self.send_via_bound;
            self.errors.add_type_error(TypeError::TaskNotSend { reason, scoped: false, bound, span });
        }
    }

    /// `s.spawn(arg)` of a scope (AS6): like `Task.spawn`, except that what the task takes may also be
    /// a shared borrow `&x` of a value whose type is `Sync`. The block of the scope waits for the
    /// task, so the borrow cannot outlive what it points to; the interpreter hands the task a copy.
    pub(super) fn check_scoped_spawn_send<'ast>(&mut self, arg: &Expr<'ast>, span: Span) {
        if !self.marker_defs.contains_key("Send") { return; }
        // A borrow goes into a task only where the task is built, `s.spawn(work(&x))`: the check that
        // keeps the block from changing `x` reads the arguments of the spawn.
        let direct = matches!(arg.kind, ExprKind::Call { .. });
        self.send_via_bound = false;
        let problem = match self.task_origins_of(arg) {
            Err(why)     => Some(why),
            Ok(origins)  => self.first_not_send_scoped(&origins, direct),
        };
        if let Some(reason) = problem {
            let bound = self.send_via_bound;
            self.errors.add_type_error(TypeError::TaskNotSend { reason, scoped: true, bound, span });
        }
    }

    fn first_not_send_scoped(&mut self, origins: &[Span], direct: bool) -> Option<String> {
        for origin in origins {
            let Some(parts) = self.task_parts.get(origin) else { continue; };
            let what   = parts.what.clone();
            let inputs = parts.inputs.clone();
            let result = parts.result;
            for (label, ty) in inputs {
                if let Some(why) = self.scoped_input_problem(&label, ty, direct) { return Some(why); }
            }
            if let Some(why) = self.send_problem(&format!("the result of {}", what), result) {
                return Some(why);
            }
        }
        None
    }

    /// One value that goes into a task of a scope: `Send`, or a shared borrow of a `Sync` value.
    fn scoped_input_problem(&mut self, label: &str, ty: TypeId, direct: bool) -> Option<String> {
        let applied = self.apply(ty);
        if let SemaType::Reference { mutable, inner, .. } = self.ctx.types.get(applied).clone() {
            if !direct {
                return Some(format!(
                    "{} is a borrow, `{}`, and a borrow can go into a task only where the task is built, as in `s.spawn(work(&x))`",
                    label, self.display_type(applied)));
            }
            if mutable {
                return Some(format!(
                    "{} is a mutable borrow, `{}`, and a task of a scope can borrow only shared data",
                    label, self.display_type(applied)));
            }
            return match self.marker_status("Sync", inner) {
                Some(true)  => None,
                Some(false) => Some(format!(
                    "{} borrows `{}`, which is not `Sync`", label, self.display_type(inner))),
                None        => Some(format!("{} borrows a type that is not known here", label)),
            };
        }
        self.send_problem(label, ty)
    }

    fn first_not_send(&mut self, origins: &[Span]) -> Option<String> {
        for origin in origins {
            let Some(parts) = self.task_parts.get(origin) else { continue; };
            let what   = parts.what.clone();
            let inputs = parts.inputs.clone();
            let result = parts.result;
            for (label, ty) in inputs {
                if let Some(why) = self.send_problem(&label, ty) { return Some(why); }
            }
            if let Some(why) = self.send_problem(&format!("the result of {}", what), result) {
                return Some(why);
            }
        }
        None
    }

    fn send_problem(&mut self, label: &str, ty: TypeId) -> Option<String> {
        match self.marker_status("Send", ty) {
            Some(true)  => None,
            Some(false) => {
                // A type parameter is named as written (`T`), not by its position.
                let applied = self.apply(ty);
                let shown = if matches!(self.ctx.types.get(applied), SemaType::Param(_)) {
                    self.param_display_name(applied)
                } else {
                    self.display_type(ty)
                };
                self.send_via_bound = matches!(self.ctx.types.get(applied), SemaType::Param(_) | SemaType::Dyn { .. });
                Some(format!("{} has type `{}`, which is not `Send`", label, shown))
            }
            None        => Some(format!("{} has a type that is not known here", label)),
        }
    }
}
