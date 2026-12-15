// src/sema/type_infer/locks.rs
//! `Mutex<T>`, `RwLock<T>` and their guards in the type checker (docs/ASYNC_SYNC_DESIGN.md, AS5b).
//!
//! `Mutex.new(v)` and `RwLock.new(v)` make a lock around a value, which has to be `Send`
//! (`TYPE-151`), because the lock keeps plain data. The lock is shared when it is cloned or sent, so
//! `Mutex<T>` and `RwLock<T>` are `Send` and `Sync` when `T` is `Send`.
//!
//! | call | gives |
//! |---|---|
//! | `m.lock()` | `MutexGuard<T>` |
//! | `rw.read()` | `RwLockReadGuard<T>` |
//! | `rw.write()` | `RwLockWriteGuard<T>` |
//! | `m.try_lock()`, `m.lock_timeout(d)` | `MutexGuard<T>` |
//! | `rw.try_read()`, `rw.read_timeout(d)` | `RwLockReadGuard<T>` |
//! | `rw.try_write()`, `rw.write_timeout(d)` | `RwLockWriteGuard<T>` |
//!
//! The `try_*` forms never wait and the `*_timeout` forms wait for at most the `Duration` (AS5e part 2).
//! They give the same guard type, and a call that did not get the lock gives a guard that was not
//! taken: the `using` that binds it runs no body, so inside the body the guard is always held.
//!
//! A guard holds the lock until the `using` block that binds it ends, so the call has to be the
//! initializer of a `using` binding (`TYPE-152`): bound any other way, nothing would ever let the lock
//! go. A guard is looked through to `T` for a field, an index and a method, and `*g` is the whole
//! value; a read guard only reads (`TYPE-153`). A guard is not `Send` and not `Sync`, and it may not
//! be live across an `await` (`TYPE-154`): the task can resume on another thread while the lock stays
//! held.

use super::atomics::arg_exprs;
use super::*;

impl<'a> InferCtx<'a> {
    /// What goes into a lock has to be `Send`. A type that is not settled yet is let through: the run
    /// time still refuses a value that cannot be copied into the lock.
    pub(super) fn check_lock_send(&mut self, what: &str, ty: TypeId, span: Span) {
        if !self.marker_defs.contains_key("Send") { return; }
        if self.marker_status("Send", ty) == Some(false) {
            let reason = format!("the value has type `{}`, which is not `Send`", self.shown(ty));
            self.errors.add_type_error(TypeError::LockNotSend { what: what.to_string(), reason, span });
        }
    }

    /// `Mutex.new(v)`, `RwLock.new(v)` and `AsyncMutex.new(v)`.
    pub(super) fn infer_lock_new<'ast>(&mut self, name: &str, args: &'ast [Arg<'ast>], span: Span) -> TypeId {
        let kind = match name {
            "Mutex" => SyncKind::Mutex,
            "AsyncMutex" => SyncKind::AsyncMutex,
            _ => SyncKind::RwLock,
        };
        let exprs = arg_exprs(args);
        if exprs.len() != 1 {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: 1, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
            return self.unknown();
        }
        let value = self.infer_expr(exprs[0]);
        self.check_lock_send(&format!("{name}.new"), value, span);
        self.ctx.types.insert(SemaType::Sync { kind, args: vec![value] })
    }

    /// `m.lock()`, `rw.read()` and `rw.write()`.
    pub(super) fn infer_lock_method<'ast>(
        &mut self,
        kind:    SyncKind,
        element: TypeId,
        method:  &str,
        args:    &'ast [Arg<'ast>],
        span:    Span,
    ) -> TypeId {
        let exprs = arg_exprs(args);
        // `try_*` and `*_timeout` (AS5e part 2) give the same guard types: the only place a guard can
        // be made is a `using` binding, and a guard that was not taken runs no body there.
        // The lock of an `AsyncMutex` is awaited: `m.lock()` and `m.lock_timeout(d)` give a task, and the
        // guard comes from the `await`. Its `try_lock()` is a plain call like the others.
        let (guard_kind, timed, awaited) = match (kind, method) {
            (SyncKind::Mutex, "lock" | "try_lock")      => (SyncKind::MutexGuard, false, false),
            (SyncKind::Mutex, "lock_timeout")           => (SyncKind::MutexGuard, true, false),
            (SyncKind::RwLock, "read" | "try_read")     => (SyncKind::RwLockReadGuard, false, false),
            (SyncKind::RwLock, "read_timeout")          => (SyncKind::RwLockReadGuard, true, false),
            (SyncKind::RwLock, "write" | "try_write")   => (SyncKind::RwLockWriteGuard, false, false),
            (SyncKind::RwLock, "write_timeout")         => (SyncKind::RwLockWriteGuard, true, false),
            (SyncKind::AsyncMutex, "try_lock")          => (SyncKind::AsyncMutexGuard, false, false),
            (SyncKind::AsyncMutex, "lock")              => (SyncKind::AsyncMutexGuard, false, true),
            (SyncKind::AsyncMutex, "lock_timeout")      => (SyncKind::AsyncMutexGuard, true, true),
            _ => {
                let on_type = format!("{}<{}>", kind.name(), self.shown(element));
                self.errors.add_type_error(TypeError::NoSuchMethod { method: method.to_string(), on_type, span });
                for e in &exprs { self.infer_expr(e); }
                return self.unknown();
            }
        };
        let needed = usize::from(timed);
        if exprs.len() != needed {
            self.errors.add_type_error(TypeError::ArgumentCountMismatch { expected: needed, found: exprs.len(), span });
            for e in &exprs { self.infer_expr(e); }
        } else if timed {
            let found = self.infer_expr(exprs[0]);
            let duration = self.duration_ty();
            self.unify(duration, found, exprs[0].span);
        }
        let guard = self.ctx.types.insert(SemaType::Sync { kind: guard_kind, args: vec![element] });
        if awaited {
            // A task: nothing is locked until it is awaited, and the `await` is what a `using` binds.
            return self.ctx.types.insert(SemaType::Task(guard));
        }
        // The call is the initializer of a `using` binding, or nothing lets the lock go.
        if !self.using_inits.contains(&span) {
            self.errors.add_type_error(TypeError::GuardNotInUsing { method: method.to_string(), awaited: false, span });
        }
        guard
    }

    /// `await` of the lock task of an `AsyncMutex` gives a guard, which has to be the initializer of a
    /// `using` binding like any other guard (`TYPE-152`).
    pub(super) fn check_awaited_lock_guard<'ast>(&mut self, inner: &'ast Expr<'ast>, awaited: TypeId, span: Span) {
        let awaited = self.apply(awaited);
        let is_lock_guard =
            matches!(self.ctx.types.get(awaited), SemaType::Sync { kind: SyncKind::AsyncMutexGuard, .. });
        if !is_lock_guard || self.using_inits.contains(&span) {
            return;
        }
        let method = match &inner.kind {
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Field { field, .. } => field.to_string(),
                _ => "lock".to_string(),
            },
            _ => "lock".to_string(),
        };
        self.errors.add_type_error(TypeError::GuardNotInUsing { method, awaited: true, span });
    }

    /// Is `ty` the type of a guard that belongs to the thread that took the lock? Holding one across an
    /// `await` is `TYPE-154`. The guard of an `AsyncMutex` is the one that may stay held.
    pub(super) fn is_thread_bound_guard(&mut self, ty: TypeId) -> bool {
        let ty = self.apply(ty);
        matches!(
            self.ctx.types.get(ty),
            SemaType::Sync { kind, .. } if kind.is_guard() && *kind != SyncKind::AsyncMutexGuard
        )
    }

    /// Does the place `e` name something that lies inside a read guard, so that writing to it would
    /// write through the guard? The place is walked from its base name outwards, the type of each
    /// step worked out from the type of the one before: the guard can be the base (`r` in
    /// `r.items[0].k` or `*r`), or a field of a struct, an element of a list, a dictionary or a
    /// tuple (by a literal index) that the path passes through (`h.g.n` when `h.g` is a read guard). The base is looked
    /// up by its binding: the type recorded for an expression cannot be used, because a field access
    /// and the name it starts with have the same span. A path through a type that is not worked out
    /// here is let through; the run-time check in `guard.rs` still refuses the write.
    pub(super) fn writes_through_read_guard<'ast>(&mut self, e: &'ast Expr<'ast>) -> Option<TypeId> {
        // The steps from the place down to its base name, outermost first.
        let mut steps: Vec<&'ast Expr<'ast>> = Vec::with_capacity(4);
        let mut cur = e;
        loop {
            match &cur.kind {
                ExprKind::Field { target, .. } | ExprKind::Index { target, .. } => { steps.push(cur); cur = target; }
                ExprKind::Deref(inner) => { steps.push(cur); cur = inner; }
                _ => break,
            }
        }
        let ExprKind::Ident(_) = &cur.kind else { return None; };
        let def_id = self.ctx.resolutions.get(cur.span)?;
        let mut ty = self.ctx.def_type(def_id)?;
        // From the base outwards: `ty` is what the next step reads from.
        for step in steps.iter().rev() {
            let bare = match self.bare_or_read_guard(ty) {
                Ok(bare) => bare,
                Err(guard) => return Some(guard),
            };
            ty = match &step.kind {
                ExprKind::Field { field, .. } => {
                    let name: &str = field;
                    match self.ctx.types.get(bare).clone() {
                        SemaType::Named { def, args } => {
                            let fields = self.struct_fields.get(&def).cloned()?;
                            let (_, raw_ty) = fields.iter().find(|(n, _)| n.as_str() == name)?;
                            self.substitute(*raw_ty, &args)
                        }
                        _ => return None,
                    }
                }
                ExprKind::Index { index, .. } => match self.ctx.types.get(bare).clone() {
                    SemaType::List(elem) | SemaType::Dictionary(_, elem) => elem,
                    // A tuple is indexed by a literal, so the element is known.
                    SemaType::Tuple(items) => match &index.kind {
                        ExprKind::Lit(Literal::Int(n)) if *n >= 0 => *items.get(*n as usize)?,
                        _ => return None,
                    },
                    _ => return None,
                },
                // `*x` of something that is not a guard reaches the same value.
                ExprKind::Deref(_) => bare,
                _ => return None,
            };
        }
        None
    }

    /// `ty` with every wrapper taken off, or the type of a read guard when one is met on the way.
    fn bare_or_read_guard(&mut self, ty: TypeId) -> Result<TypeId, TypeId> {
        let mut cur = self.apply(ty);
        loop {
            if cur == TypeId::ERROR { return Ok(cur); }
            let inner = match self.ctx.types.get(cur) {
                SemaType::GcRef(inner)
                | SemaType::Unique(inner)
                | SemaType::Shared(inner)
                | SemaType::SyncShared(inner)
                | SemaType::ArenaRef { inner, .. }
                | SemaType::PoolRef { inner, .. }
                | SemaType::OwnedRef { inner, .. }
                | SemaType::Reference { inner, .. } => *inner,
                SemaType::Sync { kind: SyncKind::RwLockReadGuard, .. } => return Err(cur),
                SemaType::Sync { kind, args } if kind.is_guard() => args[0],
                _ => return Ok(cur),
            };
            cur = self.apply(inner);
        }
    }

    /// An assignment to `target` through a read guard is refused.
    pub(super) fn check_write_through_guard<'ast>(&mut self, target: &'ast Expr<'ast>, span: Span) {
        if let Some(guard) = self.writes_through_read_guard(target) {
            let guard = self.shown(guard);
            self.errors.add_type_error(TypeError::WriteThroughReadGuard { guard, span });
        }
    }
}
