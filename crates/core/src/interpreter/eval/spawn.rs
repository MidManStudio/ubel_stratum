//! `Task.spawn`, `join`, and the worker threads (docs/ASYNC_SYNC_DESIGN.md, AS3a).
//!
//! A program that mentions `Task.spawn` runs inside a thread scope that holds the workers. Each
//! worker owns an interpreter built from the same program, so every function has the same id in
//! all of them. What crosses between interpreters is copied (`interpreter::send`): the receiver,
//! the arguments and, for an `async { }` block, the names the block uses from the code around it.
//!
//! A task is awaited at most once, and `await` and `join` are the same thing for one: whoever
//! awaits a task that no worker has taken yet runs it there and then, so a worker that waits on a
//! task it spawned can never be waiting for a thread that is waiting for it.
//!
//! The threads themselves come from an `Executor` (`interpreter::executor`). This file builds the
//! worker loops and the `main` closure and hands them over; the executor decides where they run,
//! and every wait of the pool, the main thread's included, goes through its `park_until`.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::ast::common::{Span, TierAnnotation};
use crate::ast::expressions::{Expr, ExprKind, Lambda, LambdaBody};
use crate::ast::literals::{IntSuffix, InterpolationPart, Literal};
use crate::ast::root::{Item, Program};
use crate::ast::visitor::{walk_expr, AstVisitor};
use crate::builtins::global::io::{attach_capture_sink, detach_capture_sink, share_capture_sink};
use crate::interpreter::cancel::{self, CancelToken};
use crate::interpreter::park;
use crate::interpreter::env::Environment;
use crate::interpreter::executor::{DefaultExecutor, Executor, Lend};
use crate::interpreter::pool::{Control, Next, Outcome, PoolShared, SendFn, SendTask, SlotRef, TaskHook, TaskSlot};
use crate::interpreter::send::{self, Sent};
use crate::interpreter::value::{EvalResult, FunctionId, ScopeData, Signal, TaskState, Value};

use super::{FunctionBody, FunctionDef, Interpreter};

/// What a worker needs to build the interpreter it runs tasks in.
struct WorkerSetup {
    int_literal_types: HashMap<Span, IntSuffix>,
    trait_call_sites:  HashMap<Span, String>,
    /// The values of the program's constants and statics when the pool started. A static is a copy
    /// in each worker from here on: a write to it is seen only by the task that made it.
    consts:  Vec<(String, Sent)>,
    statics: Vec<(String, Sent)>,
}

/// The number of workers when the program does not say: one fewer than the logical cores (the main
/// thread is the other one), and never fewer than one.
pub fn default_worker_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).max(1)
}

// ── Finding things in the AST ────────────────────────────────────

/// Does the program call `Task.spawn` anywhere? Only then does it need workers.
struct SpawnFinder {
    found: bool,
}

impl<'ast> AstVisitor<'ast> for SpawnFinder {
    fn visit_expr(&mut self, e: &'ast Expr<'ast>) {
        if let ExprKind::Field { target, field } = &e.kind {
            if matches!(*field, "spawn" | "scope") && matches!(target.kind, ExprKind::Ident("Task")) {
                self.found = true;
            }
        }
        walk_expr(self, e);
    }
}

/// Every lambda of the program, by its place in the source.
struct LambdaIndex<'ast> {
    map: HashMap<Span, &'ast Lambda<'ast>>,
}

impl<'ast> AstVisitor<'ast> for LambdaIndex<'ast> {
    fn visit_expr(&mut self, e: &'ast Expr<'ast>) {
        if let ExprKind::Lambda(l) = &e.kind {
            self.map.insert(l.span, l);
        }
        walk_expr(self, e);
    }
}

/// Every name a lambda mentions. More than it needs (a name it declares itself is in here too),
/// which only means a value is copied that is then not used.
struct NameCollector {
    names: BTreeSet<String>,
}

impl<'ast> AstVisitor<'ast> for NameCollector {
    fn visit_expr(&mut self, e: &'ast Expr<'ast>) {
        match &e.kind {
            ExprKind::Ident(name) => {
                self.names.insert(name.to_string());
            }
            ExprKind::SelfExpr => {
                self.names.insert("self".to_string());
            }
            ExprKind::Lit(Literal::InterpolatedStr(parts))
            | ExprKind::Lit(Literal::InterpolatedVerbatimStr(parts)) => {
                for part in parts.iter() {
                    if let InterpolationPart::Expr { expr, .. } = part {
                        self.visit_expr(expr);
                    }
                }
            }
            _ => {}
        }
        walk_expr(self, e);
    }
}

fn names_used_by<'ast>(lambda: &'ast Lambda<'ast>) -> BTreeSet<String> {
    let mut c = NameCollector { names: BTreeSet::new() };
    match &lambda.body {
        LambdaBody::Block(b) => c.visit_block(b),
        LambdaBody::Expr(e)  => c.visit_expr(e),
    }
    c.names
}

// ── The interpreter side ─────────────────────────────────────────

impl<'ast> Interpreter<'ast> {
    /// How many worker threads a program that spawns gets. Without this, the executor's
    /// `preferred_workers`, and without that `default_worker_count`. Zero is a count: the program
    /// runs with no workers, and `Task.spawn` reports that.
    pub fn set_worker_count(&mut self, n: usize) {
        self.worker_count = Some(n);
    }

    /// Who runs the workers of a program that spawns. Without this, one operating-system thread
    /// per worker (`DefaultExecutor`).
    pub fn set_executor(&mut self, executor: Arc<dyn Executor>) {
        self.executor = Some(executor);
    }

    /// A function each worker calls just before it starts a task. For tests of what runs at the
    /// same time.
    pub fn set_task_start_hook(&mut self, hook: TaskHook) {
        self.task_hook = Some(hook);
    }

    fn lambda_ast(&mut self, span: Span) -> Result<&'ast Lambda<'ast>, String> {
        if self.lambda_table.is_none() {
            let program = self.program.ok_or_else(|| "no program is loaded".to_string())?;
            let mut index = LambdaIndex { map: HashMap::new() };
            index.visit_program(program);
            self.lambda_table = Some(index.map);
        }
        self.lambda_table.as_ref().and_then(|t| t.get(&span)).copied()
            .ok_or_else(|| "an async block of the task is not in the program".to_string())
    }

    /// `Task.spawn(task)`: hand a cold task to the workers. The task is the same value afterwards,
    /// now running, and is awaited or joined like any other.
    pub(crate) fn spawn_task(&mut self, task: Value) -> EvalResult {
        self.spawn_task_in(task, None)
    }

    /// `Task.spawn(task)`, or `s.spawn(task)` for the scope `s` (AS6): a task of a scope is also
    /// recorded in the scope, which waits for it at the end of its block, and is cancelled with it.
    pub(crate) fn spawn_task_in(&mut self, task: Value, scope: Option<&ScopeData>) -> EvalResult {
        let Value::Task(cell) = &task else {
            return Err(Signal::Panic(format!("`Task.spawn` needs a task, found {}", task.type_name())));
        };
        let Some(pool) = self.pool.clone() else {
            return Err(Signal::Panic(
                "`Task.spawn` is not available here: this run has no worker threads".to_string()));
        };
        let (func, receiver, args) = match &*cell.borrow() {
            TaskState::Cold { func, receiver, args } => (*func, receiver.clone(), args.clone()),
            TaskState::Lock { .. } => return Err(Signal::Panic(
                "the lock task of an `AsyncMutex` cannot be spawned: `await` it where the lock is needed".to_string())),
            _ => return Err(Signal::Panic(
                "a task can be spawned only once, and only before it is awaited".to_string())),
        };
        let mut sendable = self.encode_task(func, receiver, args).map_err(Signal::Panic)?;
        if let Some(scope) = scope {
            sendable.control = Control::in_scope(scope.token.clone());
        }
        let slot = TaskSlot::new(sendable);
        if let Some(scope) = scope {
            scope.slots.borrow_mut().push(slot.clone());
        }
        *cell.borrow_mut() = TaskState::Spawned(SlotRef::new(slot.clone()));
        pool.submit(slot);
        Ok(task)
    }

    /// `t.cancel()`: raise the flag of a task that is running. The task stops at its next `await`,
    /// `Task.cancelled()` check or wait. A task that was already awaited has nothing to stop.
    pub(crate) fn cancel_task(&mut self, task: &Value) -> EvalResult {
        let Value::Task(cell) = task else {
            return Err(Signal::Panic(format!("`cancel` needs a task, found {}", task.type_name())));
        };
        let state = cell.borrow();
        match &*state {
            TaskState::Spawned(slot) => {
                slot.control().token.cancel();
                Ok(Value::Void)
            }
            TaskState::Awaited => Ok(Value::Void),
            _ => Err(Signal::Panic(
                "`cancel` needs a task that was started with `Task.spawn` or in a scope".to_string())),
        }
    }

    /// `t.capture()`: the same task, awaited so that a panic in it arrives as a failure that carries
    /// the panic message. The task `t` counts as awaited.
    pub(crate) fn capture_task(&mut self, task: Value) -> EvalResult {
        let Value::Task(cell) = &task else {
            return Err(Signal::Panic(format!("`capture` needs a task, found {}", task.type_name())));
        };
        let state = std::mem::replace(&mut *cell.borrow_mut(), TaskState::Awaited);
        if matches!(state, TaskState::Awaited) {
            return Err(Signal::Panic("a task can be awaited only once, and this one already was".to_string()));
        }
        let inner = Value::Task(std::rc::Rc::new(std::cell::RefCell::new(state)));
        Ok(Value::Task(std::rc::Rc::new(std::cell::RefCell::new(TaskState::Captured(Box::new(inner))))))
    }

    /// `Task.scope()`: a scope whose tasks are cancelled when the task that opens it is.
    pub(crate) fn new_scope(&mut self) -> Value {
        Value::Scope(std::rc::Rc::new(ScopeData {
            token: CancelToken::new(cancel::current()),
            slots: std::cell::RefCell::new(Vec::new()),
        }))
    }

    /// A method called on a scope: `s.spawn(task)` and `s.cancel()`.
    pub(crate) fn scope_method(&mut self, scope: std::rc::Rc<ScopeData>, name: &str, args: Vec<Value>) -> EvalResult {
        match (name, args.len()) {
            ("spawn", 1) => {
                let task = args.into_iter().next().unwrap_or(Value::Void);
                self.spawn_task_in(task, Some(&scope))
            }
            ("cancel", 0) => {
                scope.token.cancel();
                Ok(Value::Void)
            }
            ("spawn", _) => Err(Signal::Panic("`spawn` takes one task".to_string())),
            ("cancel", _) => Err(Signal::Panic("`cancel` takes no arguments".to_string())),
            _ => Err(Signal::Panic(format!("a scope has no method '{name}'"))),
        }
    }

    /// The end of a `Task.scope()` block: wait for every task spawned in the scope, whatever
    /// happened to the task that opened it, and hand back what the block has to raise, if anything:
    /// the failure or panic of a task that nobody awaited (the first by the order of the spawns). A
    /// task that was cancelled, and a task whose outcome an `await` already took, raise nothing.
    pub(crate) fn finish_scope(&mut self, scope: &ScopeData) -> Option<Signal> {
        let _keep = cancel::suppress();
        let mut raised: Option<Signal> = None;
        let mut next = 0;
        loop {
            let slot = match scope.slots.borrow().get(next) {
                Some(s) => s.clone(),
                None    => break,
            };
            next += 1;
            // A worker runs a child that no one has taken yet, as `join_slot` does.
            if self.is_worker {
                if let Some(task) = slot.claim() {
                    let outcome = self.run_send_task(task);
                    if let Some(pool) = self.pool.clone() {
                        pool.finish(&slot, outcome);
                    } else {
                        slot.finish(outcome);
                    }
                }
            }
            let _ = park::park_until(&|| slot.is_done());
            if let Some(outcome) = slot.try_take_outcome() {
                let sig = match outcome {
                    Outcome::Done(_) | Outcome::Cancelled => None,
                    Outcome::Failed(sent) => Some(Signal::Fail(sent.decode().pop().unwrap_or(Value::Void))),
                    Outcome::Panicked(msg) => Some(Signal::Panic(msg)),
                };
                if raised.is_none() {
                    raised = sig;
                }
            }
        }
        raised
    }

    /// Wait for a spawned task, running it here if no worker has taken it yet.
    pub(crate) fn join_slot(&mut self, slot: Arc<TaskSlot>) -> EvalResult {
        // A worker that finds the task still queued runs it itself, so that it never waits for a
        // thread that is waiting for it. The thread that started the pool only waits: a task run
        // there would see and change the statics of the program instead of a worker's copy.
        let claimed = if self.is_worker { slot.claim() } else { None };
        let outcome = match claimed {
            Some(task) => self.run_send_task(task),
            None => {
                // Another thread has the task, or the task has not been picked up and this is the
                // thread that started the pool. Park through the executor until it has ended.
                let Some(pool) = self.pool.clone() else {
                    return Err(Signal::Panic(
                        "this task was spawned on worker threads that are no longer running".to_string()));
                };
                match cancel::current_for_wait() {
                    // The thread that runs `main` has no token and cannot be cancelled: its join
                    // parks through the host every time, even when the task has already ended.
                    None => pool.executor().park_until(&|| slot.is_done()),
                    // A task that is cancelled while it waits stops waiting (AS6).
                    Some(_) => park::park_until(&|| slot.is_done()).map_err(|_| Signal::Cancelled)?,
                }
                slot.take()
            }
        };
        match outcome {
            Outcome::Done(sent)    => Ok(sent.decode().pop().unwrap_or(Value::Void)),
            Outcome::Failed(sent)  => Err(Signal::Fail(sent.decode().pop().unwrap_or(Value::Void))),
            Outcome::Panicked(msg) => Err(Signal::Panic(msg)),
            Outcome::Cancelled     => Err(Signal::Cancelled),
        }
    }

    fn encode_task(
        &mut self,
        func:     FunctionId,
        receiver: Option<Value>,
        args:     Vec<Value>,
    ) -> Result<SendTask, String> {
        let has_receiver = receiver.is_some();
        let n_args = args.len();
        let mut values: Vec<Value> = Vec::with_capacity(n_args + 1);
        values.extend(receiver);
        values.extend(args);

        let sfn = if func < self.declared_functions {
            SendFn::Declared(func)
        } else {
            let span = *self.lambda_origin.get(&func)
                .ok_or_else(|| "a closure cannot be sent to another task".to_string())?;
            let lambda = self.lambda_ast(span)?;
            let mut captured = Vec::new();
            for name in names_used_by(lambda) {
                if let Some(v) = self.functions[func].closure.local_get(&name) {
                    values.push(v.clone());
                    captured.push(name);
                }
            }
            SendFn::Lambda { span, captured }
        };
        let sent = send::encode(&values, self.declared_functions)?;
        Ok(SendTask { func: sfn, has_receiver, n_args, values: sent, control: Control::detached() })
    }

    /// Run a task that was copied out of some interpreter, in this one.
    pub(crate) fn run_send_task(&mut self, task: SendTask) -> Outcome {
        let SendTask { func, has_receiver, n_args, values, control } = task;
        // A task that no worker had started and that a `join` runs inline is part of the task that
        // runs it: that task is stuck inside this one until it ends, so its cancellation stops this
        // one too. A task that a worker starts has no runner and answers to its own token alone.
        let token = match cancel::current() {
            Some(runner) => CancelToken::joined(control.token.clone(), runner),
            None         => control.token.clone(),
        };
        // A task that was cancelled before it started never runs.
        if token.is_cancelled() {
            return Outcome::Cancelled;
        }
        let _entered = cancel::enter(Some(token));
        let mut vals = values.decode();
        let captured = vals.split_off(has_receiver as usize + n_args);
        let args = vals.split_off(has_receiver as usize);
        let receiver = if has_receiver { vals.pop() } else { None };

        let (id, temporary) = match func {
            SendFn::Declared(id) => (id, false),
            SendFn::Lambda { span, captured: names } => match self.register_task_lambda(span, &names, captured) {
                Ok(id)   => (id, true),
                Err(msg) => return Outcome::Panicked(msg),
            },
        };
        let result = match receiver {
            Some(r) => self.run_method(id, r, &args),
            None    => self.run_function(id, &args),
        };
        // The entry made for an async block is not needed again, unless something made a function
        // after it (a lambda the block created could still be reachable).
        if temporary && self.functions.len() == id + 1 {
            self.functions.pop();
        }
        let outcome = match result {
            Ok(v) | Err(Signal::Return(v)) => match send::encode(&[v], self.declared_functions) {
                Ok(sent) => Outcome::Done(sent),
                Err(msg) => Outcome::Panicked(format!("a task could not return its result: {msg}")),
            },
            Err(Signal::Fail(v)) => match send::encode(&[v], self.declared_functions) {
                Ok(sent) => Outcome::Failed(sent),
                Err(msg) => Outcome::Panicked(format!("a task could not return its failure: {msg}")),
            },
            Err(Signal::Panic(msg))  => Outcome::Panicked(msg),
            Err(Signal::Cancelled)   => Outcome::Cancelled,
            Err(Signal::Break(_))    => Outcome::Panicked("break outside loop".to_string()),
            Err(Signal::Continue)    => Outcome::Panicked("continue outside loop".to_string()),
        };
        // A task of a scope that fails or panics cancels the scope: the tasks beside it stop.
        if matches!(outcome, Outcome::Failed(_) | Outcome::Panicked(_)) {
            if let Some(scope) = &control.scope {
                scope.cancel();
            }
        }
        outcome
    }

    /// A function entry for an `async { }` block that was sent here, closed over the module scope
    /// of this interpreter and the values that came with it.
    fn register_task_lambda(
        &mut self,
        span:     Span,
        names:    &[String],
        captured: Vec<Value>,
    ) -> Result<FunctionId, String> {
        let lambda = self.lambda_ast(span)?;
        let mut env: Environment = self.module_scope.clone();
        env.push();
        for (name, value) in names.iter().zip(captured) {
            env.define(name, value);
        }
        let params: Vec<String> = lambda.params.iter().map(|p| p.name.to_string()).collect();
        let body = match &lambda.body {
            LambdaBody::Block(b) => FunctionBody::Ast { block: *b },
            LambdaBody::Expr(e)  => FunctionBody::ExprBody { expr: e },
        };
        Ok(self.alloc_function(FunctionDef {
            name: None,
            params,
            body,
            closure: env,
            tier: TierAnnotation::High,
            is_async: false,
        }))
    }

    // ── The pool ─────────────────────────────────────────────────

    /// Does the program need workers?
    pub(super) fn program_spawns(program: &Program<'_>) -> bool {
        let mut finder = SpawnFinder { found: false };
        finder.visit_program(program);
        finder.found
    }

    /// Run `main` with a pool of workers beside it. The workers and `main` are handed to the
    /// executor, which starts the workers on its own threads (or fibers), runs `main` on the
    /// calling thread and returns when `main` has ended and the workers have returned. Workers
    /// borrow the program, so none of this needs any `unsafe`.
    pub(super) fn run_main_with_pool(&mut self, program: &'ast Program<'ast>) -> Result<(), String> {
        self.run_named_with_pool(program, "main")
    }

    pub(super) fn run_named_with_pool(
        &mut self,
        program: &'ast Program<'ast>,
        name:    &str,
    ) -> Result<(), String> {
        let exec: Arc<dyn Executor> = match &self.executor {
            Some(e) => e.clone(),
            None    => Arc::new(DefaultExecutor::new()),
        };
        let workers = self.worker_count.or_else(|| exec.preferred_workers()).unwrap_or_else(default_worker_count);
        if workers == 0 || cfg!(target_arch = "wasm32") {
            return self.run_named(name);
        }
        let setup = self.worker_setup(program);
        let shared = PoolShared::new(exec.clone(), self.task_hook.clone());
        let sink = share_capture_sink();

        let worker = |index: usize| {
            attach_capture_sink(sink.clone());
            park::attach(exec.clone());
            // An index past the workers that were asked for is an extra one (AS5f): the pool started it
            // because a task on a worker had to wait, and it ends when it has nothing to do for a while.
            let extra = index >= workers;
            if extra {
                shared.extra_started();
            }
            park::attach_blocking(shared.clone());
            let mut interp = Interpreter::<'ast>::new_detached();
            interp.prepare_worker(program, &setup, shared.clone());
            interp.worker_loop(&shared, extra);
            // The thread may be one the host keeps: leave no capture buffer and no executor
            // attached to it.
            park::detach_blocking();
            park::detach();
            attach_capture_sink(None);
        };
        let stop = || shared.shut_down();
        let mut entry_result: Option<Result<(), String>> = None;
        let mut entry = || {
            park::attach(exec.clone());
            self.pool = Some(shared.clone());
            entry_result = Some(self.run_named(name));
            self.pool = None;
            park::detach();
        };

        let started = exec.run(Lend::new(workers, &worker, &mut entry, &stop));
        detach_capture_sink();
        started?;
        entry_result.unwrap_or_else(|| Err("the executor returned without running the program".to_string()))
    }

    fn worker_setup(&self, program: &Program<'_>) -> WorkerSetup {
        let mut consts = Vec::new();
        let mut statics = Vec::new();
        for item in program.items.iter().copied() {
            match item {
                Item::Const(c) => {
                    if let Some(v) = self.env.get(c.name) {
                        if let Ok(sent) = send::encode(&[v.clone()], self.declared_functions) {
                            consts.push((c.name.to_string(), sent));
                        }
                    }
                }
                Item::Static(s) => {
                    if let Some(v) = self.statics.get(s.name) {
                        if let Ok(sent) = send::encode(&[v.clone()], self.declared_functions) {
                            statics.push((s.name.to_string(), sent));
                        }
                    }
                }
                _ => {}
            }
        }
        WorkerSetup {
            int_literal_types: self.int_literal_types.clone(),
            trait_call_sites:  self.trait_call_sites.clone(),
            consts,
            statics,
        }
    }

    /// Build the state of a worker: everything the program declares, registered in the same order
    /// as in the interpreter that started the pool, and the constants and statics as they were.
    fn prepare_worker(&mut self, program: &'ast Program<'ast>, setup: &WorkerSetup, shared: Arc<PoolShared>) {
        self.set_int_literal_types(setup.int_literal_types.clone());
        self.set_trait_call_sites(setup.trait_call_sites.clone());
        let top_level_fns = self.register_items(program);
        self.declared_functions = self.functions.len();
        for (name, sent) in &setup.consts {
            if let Some(v) = sent.clone().decode().pop() {
                self.env.define(name, v);
            }
        }
        for (name, sent) in &setup.statics {
            if let Some(v) = sent.clone().decode().pop() {
                self.statics.insert(name.clone(), v);
            }
        }
        let module_scope = self.env.snapshot();
        for id in top_level_fns.iter().copied() {
            self.functions[id].closure = module_scope.clone();
        }
        self.module_scope = module_scope;
        self.module_scope_ready = true;
        self.program = Some(program);
        self.pool = Some(shared);
        self.is_worker = true;
    }

    fn worker_loop(&mut self, shared: &Arc<PoolShared>, extra: bool) {
        loop {
            let slot = match shared.next_for(extra) {
                Next::Task(slot) => slot,
                Next::Stop | Next::Retire => break,
            };
            if let Some(task) = slot.claim() {
                if let Some(hook) = &shared.hook {
                    hook();
                }
                let outcome = self.run_send_task(task);
                shared.finish(&slot, outcome);
            }
        }
    }
}
