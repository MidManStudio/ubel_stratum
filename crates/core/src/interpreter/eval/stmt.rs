// src/interpreter/eval/stmt.rs
//! Statement and block evaluation.

#![allow(dead_code)]

use crate::ast::expressions::{Expr, IfBranchBody};
use crate::ast::statements::{AllocatorKind, BindingTarget, Block, Stmt, StmtKind, UsingBinding};
use crate::interpreter::eval::{expr, pattern, Interpreter};
use crate::interpreter::value::{EvalResult, Signal, Value};

// ── Block entry points ────────────────────────────────────────────

/// Evaluate a block: push scope, run all stmts in order, run deferred
/// expressions in LIFO order on exit, pop scope.
///
/// This is the standard entry point used everywhere except loop bodies
/// where the loop variable must share the block's scope.
pub fn eval_block<'ast>(interp: &mut Interpreter<'ast>, block: &Block<'ast>) -> EvalResult {
    interp.tick_step()?;
    let mut deferred: Vec<&'ast Expr<'ast>> = Vec::new();
    interp.env.push();
    let mut last = Value::Void;

    for &stmt in block.stmts {
        match eval_stmt(interp, &stmt, &mut deferred) {
            Ok(v)  => last = v,
            Err(sig) => {
                run_deferred(interp, &deferred);
                interp.env.pop();
                return Err(sig);
            }
        }
    }

    run_deferred(interp, &deferred);
    interp.env.pop();
    Ok(last)
}

/// Run a block's statements in the *current* scope without pushing a new one.
///
/// Used for:
/// - Loop bodies (where the iteration variable lives in the same scope)
/// - `try` catch bodies (scope is already pushed by the caller)
/// - `using` bodies (bindings pushed before entering)
pub fn eval_block_in_scope<'ast>(
    interp: &mut Interpreter<'ast>,
    block:  &Block<'ast>,
) -> EvalResult {
    let mut deferred: Vec<&'ast Expr<'ast>> = Vec::new();
    let mut last = Value::Void;

    for &stmt in block.stmts {
        match eval_stmt(interp, &stmt, &mut deferred) {
            Ok(v)    => last = v,
            Err(sig) => {
                run_deferred(interp, &deferred);
                return Err(sig);
            }
        }
    }

    run_deferred(interp, &deferred);
    Ok(last)
}

/// Evaluate an `if`/`elif`/`else` branch body — either a `{ block }`
/// (via `eval_block`, its own scope) or the single-line `then expr`
/// form. Shared by `StmtKind::If` (below) and `ExprKind::If`
/// (eval/expr.rs), same relationship `eval_block` already has to its
/// two callers.
pub(crate) fn eval_if_branch_body<'ast>(
    interp: &mut Interpreter<'ast>,
    body: &IfBranchBody<'ast>,
) -> EvalResult {
    match body {
        IfBranchBody::Expr(e)  => expr::eval_expr(interp, e),
        IfBranchBody::Block(b) => eval_block(interp, b),
    }
}

/// `using let a = .., let b = .. { body }`: bind in order, run the body, then call the
/// `dispose` of every bound value that has a `Dispose` impl, last binding first, on
/// every way out of the block (end, `return`, `break`, `continue`, `fail`, panic).
///
/// A binding whose initializer did not finish is never disposed, and neither is a
/// later one, but the earlier ones are. The value disposed is the one the binding was
/// initialized with, so assigning to a `let mut` binding inside the block does not
/// change what is cleaned up. The body's own `defer` expressions run first.
fn eval_using<'ast>(
    interp:   &mut Interpreter<'ast>,
    bindings: &[UsingBinding<'ast>],
    body:     &Block<'ast>,
) -> EvalResult {
    interp.env.push();
    let mut bound: Vec<Value> = Vec::with_capacity(bindings.len());
    let mut outcome: EvalResult = Ok(Value::Void);
    let mut skipped = false;

    for b in bindings.iter() {
        match expr::eval_expr(interp, b.value) {
            // A guard that a `try_*` or `*_timeout` call did not get (AS5e part 2): there is nothing to
            // hold or let go, the body does not run, and the bindings before this one end as they would
            // after the body.
            Ok(Value::Guard(g)) if g.is_untaken() => {
                skipped = true;
                break;
            }
            Ok(val) => {
                bound.push(val.clone());
                interp.env.define(b.name, val);
            }
            Err(sig) => {
                outcome = Err(sig);
                break;
            }
        }
    }
    if outcome.is_ok() && !skipped {
        outcome = eval_block_in_scope(interp, body);
    }

    // Every cleanup runs, even after one of them panics. A panic that is already
    // on its way out is kept; a panic in a cleanup otherwise replaces whatever
    // the block was leaving with (a `return`, a `break`, a `fail`).
    for val in bound.iter().rev() {
        // A scope (AS6) ends here: its tasks are waited for, after being cancelled when the block ends in
        // a failure, a panic or a cancellation. What a task that nobody awaited ended with is raised
        // when the block was leaving normally. A block that ended in a cancellation because one of its
        // own tasks failed raises that failure instead; one that ended in a cancellation of its own
        // task (and nothing else) is over quietly.
        if let Value::Scope(scope) = val {
            if matches!(outcome, Err(Signal::Fail(_) | Signal::Panic(_) | Signal::Cancelled)) {
                scope.token.cancel();
            }
            let raised = interp.finish_scope(scope);
            let replace = match (&outcome, raised) {
                (Err(Signal::Cancelled), r) if !crate::interpreter::cancel::current_is_cancelled() => {
                    Some(match r { Some(sig) => Err(sig), None => Ok(Value::Void) })
                }
                (Ok(_) | Err(Signal::Return(_) | Signal::Break(_) | Signal::Continue), Some(sig)) => Some(Err(sig)),
                _ => None,
            };
            if let Some(o) = replace {
                outcome = o;
            }
            continue;
        }
        // A lock guard (AS5b) ends here: it puts back what it changed, unless a panic is on its way
        // out of the block, and lets the lock go. A guard cannot be told apart by a `Dispose` impl:
        // it is built in.
        if let Value::Guard(g) = val {
            let unwinding = matches!(outcome, Err(Signal::Panic(_)));
            if let Err(msg) = g.release(unwinding, interp.declared_functions) {
                if !unwinding {
                    outcome = Err(Signal::Panic(msg));
                }
            }
            continue;
        }
        let Some((func, receiver)) = interp.dispose_target(val) else { continue; };
        if let Err(sig) = interp.run_method(func, receiver, &[]) {
            if !matches!(outcome, Err(Signal::Panic(_))) {
                outcome = Err(sig);
            }
        }
    }

    interp.env.pop();
    outcome
}

/// Run deferred expressions in LIFO order.
/// Errors are silently swallowed so they don't mask the signal that caused
/// scope exit.
fn run_deferred<'ast>(interp: &mut Interpreter<'ast>, deferred: &[&'ast Expr<'ast>]) {
    for &e in deferred.iter().rev() {
        let _ = expr::eval_expr(interp, e);
    }
}

// ── Statement dispatch ────────────────────────────────────────────

/// Evaluate a single statement, appending any `defer` expressions to
/// `deferred` for the enclosing block to execute on scope exit.
pub fn eval_stmt<'ast>(
    interp:   &mut Interpreter<'ast>,
    stmt:     &Stmt<'ast>,
    deferred: &mut Vec<&'ast Expr<'ast>>,
) -> EvalResult {
    use crate::ast::expressions::MatchArmBody;

    interp.tick_step()?;
    match &stmt.kind {

        // ── Variable binding ──────────────────────────────────────
        StmtKind::Let { binding, ty: _, value, .. } => {
            let val = expr::eval_expr(interp, value)?;
            // D32.2 (S2c): inside a LOW function a `@copy` struct is copied when it is bound to a name.
            let val = if interp.in_low { interp.copy_if_copy_struct(&val) } else { val };
            bind_target(interp, binding, val);
            Ok(Value::Void)
        }

        // ── Expression statement ───────────────────────────────────
        StmtKind::Expr(e) => expr::eval_expr(interp, e),

        // ── Return ────────────────────────────────────────────────
        StmtKind::Return(maybe_e) => {
            let val = match maybe_e {
                Some(e) => expr::eval_expr(interp, e)?,
                None    => Value::Void,
            };
            Err(Signal::Return(val))
        }

        // ── Fail (typed error raise) ───────────────────────────────
        StmtKind::Fail(e) => {
            let val = expr::eval_expr(interp, e)?;
            Err(Signal::Fail(val))
        }

        // ── Break / Continue ──────────────────────────────────────
        StmtKind::Break(maybe_e) => {
            let val = match maybe_e {
                Some(e) => Some(expr::eval_expr(interp, e)?),
                None    => None,
            };
            Err(Signal::Break(val))
        }

        StmtKind::Continue => Err(Signal::Continue),

        // ── Defer ─────────────────────────────────────────────────
        // The expression is not evaluated now — it is pushed onto the
        // defer list and run when the enclosing block exits.
        StmtKind::Defer(e) => {
            deferred.push(e);
            Ok(Value::Void)
        }

        // ── If / elif / else ──────────────────────────────────────
        StmtKind::If(if_node) => {
            let cond = expr::eval_expr(interp, if_node.condition)?;
            if cond.is_truthy()? {
                return eval_if_branch_body(interp, &if_node.then_body);
            }
            for elif in if_node.elif_branches {
                let c = expr::eval_expr(interp, elif.condition)?;
                if c.is_truthy()? {
                    return eval_if_branch_body(interp, &elif.body);
                }
            }
            match &if_node.else_body {
                Some(b) => eval_if_branch_body(interp, b),
                None    => Ok(Value::Void),
            }
        }

        // ── Match ─────────────────────────────────────────────────
        StmtKind::Match { scrutinee, arms } => {
            let scrutinee_val = expr::eval_expr(interp, scrutinee)?;
            for arm in arms.iter() {
                // Push a scope for pattern bindings.
                interp.env.push();
                let matched = pattern::match_pattern(
                    &arm.pattern, &scrutinee_val, &mut interp.env,
                    pattern::PatternTables { enums: &interp.enum_table, aliases: &interp.type_aliases },
                );
                if matched {
                    // Check guard (can reference pattern bindings).
                    let guard_ok = match arm.guard {
                        Some(g) => expr::eval_expr(interp, g)?.is_truthy()?,
                        None    => true,
                    };
                    if guard_ok {
                        let result = match &arm.body {
                            MatchArmBody::Expr(e)  => expr::eval_expr(interp, e),
                            MatchArmBody::Block(b) => eval_block_in_scope(interp, b),
                        };
                        interp.env.pop();
                        return result;
                    }
                }
                interp.env.pop(); // pop if pattern didn't match or guard failed
            }
            // No arm matched — return Void (exhaustiveness is a sema concern).
            Ok(Value::Void)
        }

        // ── For loop ──────────────────────────────────────────────
        // The loop variable lives in the same scope as the body stmts
        // (no double-push). `eval_block_in_scope` is used for the body.
        StmtKind::For { binding, iter, body } => {
            let coll = expr::unwrap_ownership(expr::eval_expr(interp, iter)?);

            // A struct or an enum with an `impl Iterator<T>` is walked by
            // calling its `next` until that returns `null`, so the loop is
            // lazy (an endless iterator is stopped by `break`) and advances
            // the value itself: a struct is shared, so after the loop it
            // stands where `next` left it. Sema accepts no other value here
            // that is not a built-in one.
            if let Some(next) = interp.iterator_next(&coll) {
                loop {
                    let item = interp.call_method(next, coll.clone(), &[])?;
                    if matches!(item, Value::Null) { break; }

                    interp.env.push();
                    bind_target(interp, binding, item);
                    let res = eval_block_in_scope(interp, body);
                    interp.env.pop();

                    match res {
                        Ok(_) | Err(Signal::Continue) => {}
                        Err(Signal::Break(v)) => return Ok(v.unwrap_or(Value::Void)),
                        Err(sig)              => return Err(sig),
                    }
                }
                return Ok(Value::Void);
            }

            let items = value_to_iter_vec(coll)?;

            for item in items {
                interp.env.push();
                bind_target(interp, binding, item);

                let res = eval_block_in_scope(interp, body);
                interp.env.pop();

                match res {
                    Ok(_) | Err(Signal::Continue) => {}
                    Err(Signal::Break(v)) => return Ok(v.unwrap_or(Value::Void)),
                    Err(sig)              => return Err(sig),
                }
            }
            Ok(Value::Void)
        }

        // ── While loop ────────────────────────────────────────────
        StmtKind::While { condition, body } => {
            loop {
                let cond = expr::eval_expr(interp, condition)?;
                if !cond.is_truthy()? { break; }

                match eval_block(interp, body) {
                    Ok(_) | Err(Signal::Continue) => {}
                    Err(Signal::Break(v)) => return Ok(v.unwrap_or(Value::Void)),
                    Err(sig)              => return Err(sig),
                }
            }
            Ok(Value::Void)
        }

        // ── Infinite loop ─────────────────────────────────────────
        StmtKind::Loop(body) => {
            loop {
                match eval_block(interp, body) {
                    Ok(_) | Err(Signal::Continue) => {}
                    Err(Signal::Break(v)) => return Ok(v.unwrap_or(Value::Void)),
                    Err(sig)              => return Err(sig),
                }
            }
        }

        // ── With block (arena / allocator) ────────────────────────
        // Tier enforcer already validated the tier constraint. Arena,
        // Gc, and Heap are all transparent blocks in the tree-walker —
        // real bump-allocation lands with the LLVM backend. Pool is the
        // one exception: `Pool.new()` (crate::builtins::instance::
        // pool_methods) needs a real capacity to size its slot table,
        // and unlike `List.new()` it has no generic argument of its own
        // to supply one — see `Interpreter::pool_capacity_stack`.
        StmtKind::With { allocator, body } => {
            if let AllocatorKind::Pool { count, .. } = allocator {
                let cap_val = expr::eval_expr(interp, count)?;
                let cap = match cap_val {
                    Value::Int(n) if n >= 0 => n as usize,
                    other => return Err(Signal::Panic(format!(
                        "pool capacity must be a non-negative int, got {}", other.type_name()
                    ))),
                };
                interp.pool_capacity_stack.push(cap);
                let result = eval_block(interp, body);
                interp.pool_capacity_stack.pop();
                result
            } else {
                eval_block(interp, body)
            }
        }

        // ── Using (RAII resource management) ─────────────────────
        StmtKind::Using { bindings, body } => eval_using(interp, bindings, body),

        // ── Destructuring (`extract`) ──────────────────────────────
        StmtKind::Extract { pattern, value } => {
            let val = expr::eval_expr(interp, value)?;
            pattern::bind_destructure_pattern(pattern, val, &mut interp.env);
            Ok(Value::Void)
        }

        // ── Try / catch ───────────────────────────────────────────
        StmtKind::Try { body, catch_binding, catch_body } => {
            match eval_block(interp, body) {
                Ok(v) => Ok(v),
                Err(Signal::Fail(err_val)) => match catch_body {
                    Some(cb) => {
                        interp.env.push();
                        if let Some(name) = catch_binding {
                            interp.env.define(name, err_val);
                        }
                        let r = eval_block_in_scope(interp, cb);
                        interp.env.pop();
                        r
                    }
                    // `fail` with no catch body is swallowed — returns Null.
                    None => Ok(Value::Null),
                },
                // Non-Fail signals (Return, Break, Continue, Panic) propagate.
                Err(other) => Err(other),
            }
        }

        // ── Unsafe block ──────────────────────────────────────────
        // No unsafe boundary in the tree-walker — treat as a normal block.
        StmtKind::Unsafe(body) => eval_block(interp, body),
    }
}

// ── Binding helpers ───────────────────────────────────────────────

/// Bind a value to a BindingTarget in the current (innermost) scope.
pub fn bind_target<'ast>(
    interp: &mut Interpreter<'ast>,
    target: &BindingTarget<'ast>,
    value:  Value,
) {
    match target {
        BindingTarget::Ident(name) => interp.env.define(name, value),
        BindingTarget::Destructure(pat) => {
            pattern::bind_destructure_pattern(pat, value, &mut interp.env);
        }
    }
}

// ── Iterator helper ───────────────────────────────────────────────

/// Convert a runtime Value into a Vec for use as a for-loop iterator.
///
/// Supports:
/// - `Value::List`  — elements in order
/// - `Value::Tuple` — elements in order
/// - `Value::Str`   — Unicode scalar values as `Value::Char`
///
/// Range expressions (`0..10`) are evaluated to `Value::List` by
/// the BinOp evaluator in `eval_expr.rs`, so they arrive here already
/// as lists.
/// `for x in <expr> { }`'s runtime side — DATASTRUCTURES.md §1 for the
/// `Value::Pool` arm specifically: walks every currently-occupied slot
/// in index order (via `PoolData::iter_occupied`), holes skipped — the
/// actual skipfield behavior. Deliberately bare values, not `(Handle, T)`
/// pairs: pairing would need `for (h, v) in pool { }` to work, which
/// needs per-name destructure-binding typing that `record_binding`
/// doesn't actually do yet (`BindingTarget::Destructure` records one
/// type for the whole pattern's span, not a type per bound name — see
/// that function's own doc comment) — a real, separate gap, not solved
/// here. Bare-value iteration doesn't depend on it and covers the
/// "process every live entry" case; handle-per-item is a genuine
/// follow-up once destructure-binding typing exists for real.
///
/// `Value::Queue` is walked front to back (the order `dequeue` returns
/// and the order it prints in), `Value::Stack` bottom to top (the order it
/// prints in, so `Stack[1, 2, 3]` yields 1, 2, 3 and `peek` is the last
/// item), and `Value::Dict` as `(key, value)` tuples in insertion order.
/// Each is a snapshot: changing the collection inside the loop does not
/// change what the loop visits. Sema rejects a `for` over any other value
/// (`TYPE-135`), so the panic below is for a value sema could not see.
fn value_to_iter_vec(val: Value) -> Result<Vec<Value>, Signal> {
    match val {
        Value::List(rc)  => Ok(rc.borrow().clone()),
        Value::Tuple(v)  => Ok(v),
        Value::Str(s)    => Ok(s.chars().map(Value::Char).collect()),
        Value::Pool(rc)  => Ok(rc.borrow().iter_occupied().cloned().collect()),
        Value::InlineList(rc) => Ok(rc.borrow().items.clone()),
        Value::Queue(rc) => Ok(rc.borrow().iter().cloned().collect()),
        Value::Stack(rc) => Ok(rc.borrow().clone()),
        Value::Dict(rc)  => Ok(rc.borrow().iter()
            .map(|(k, v)| Value::Tuple(vec![k.clone(), v.clone()]))
            .collect()),
        other => Err(Signal::Panic(format!(
            "cannot iterate over value of type '{}'", other.type_name()
        ))),
    }
    }
