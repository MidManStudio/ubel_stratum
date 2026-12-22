# Async and Synchronization: Design Record

> **Status: decisions made 2026-11-14 in a design session; nothing is built.**
> This document records what the compiler and interpreter do with `async`, `await`, `Task` and
> shared state today (read from source and confirmed by running programs), the decisions taken,
> the options that were weighed, what each choice costs, the outside work that was checked
> against the design, the details that are still open (each with a recommended default), and a
> delivery order. Modules (`summon`) are a separate design session and are not covered here.
> Once a slice is built, its entry moves to a "What ASn settled" note in section 0, as in
> `docs/TRAITS_DESIGN.md`.

---

## 0. Decisions (2026-11-14)

Every row was a question with options and a recommendation. A row marked **against the
recommendation** records a choice that differs from the recommended option; section 3 states what
those choices cost.

| Id | Question | Chosen |
|---|---|---|
| **A1** | What "sync" covers | All three senses: locks, atomics, channels and thread safety; blocking code beside async in MID and LOW; frame lock-step in the game loop. |
| **A2** | Order of design topics | Async and synchronization together, first (**against the recommendation**, which was modules first). Modules follow. |
| **A3** | Concurrency in the interpreter | Real threads in the interpreter too (**against the recommendation**, which was a single-threaded interpreter with cooperative tasks). |
| **A4** | Requirement on concurrency | Genuine parallelism: tasks run at the same time on several OS threads. A single-threaded event loop that interleaves tasks does not meet the requirement. |
| **A5** | Which tiers can start parallel work (spawn, channels, locks, atomics) | All three tiers. In MID and LOW the primary form is scoped. |
| **A6** | Which tiers get `async`/`await` and detached tasks | All three tiers, Rust-like (**against the recommendation**, which was HIGH only). |
| **A7** | How sharing between parallel tasks is kept safe | A compile-time rule: only sendable values cross into a task. Ordinary HIGH data (a `List`, a struct) is copied at the boundary. Sharing goes through `SyncShared`, `Channel`, `Atomic` and the lock types. `Unique` is moved. |
| **A8** | How a task suspends | Compiler-generated state machines (stackless). |
| **A9** | Hot or cold tasks | Cold. Calling an async function does nothing until the task is awaited or spawned. |
| **A10** | Where a detached MID task allocates | It owns a private arena, freed when the task ends. |
| **A11** | Which synchronization primitives ship | The Rust-like full set: `Mutex`, `RwLock`, `Condvar`, `Semaphore`, plus `Barrier`, `Atomic`, `Channel` (**against the recommendation**, which was a small core). |
| **A12** | Who runs the tasks | A built-in thread pool that the engine can replace. |
| **A13** | What `spawn` guarantees | Real parallelism or an error. The wasm playground, which has no threads, gets the error. |
| **A14** | How a scope whose tasks borrow waits | It is a blocking scope: the parent waits and helps run tasks, and a cancelled scope waits for its children. |
| **A15** | Lock guards across `await` | Forbidden at compile time. An async-aware `Mutex` is provided for the cases that need to hold a lock across `await`. |
| **A16** | What `SyncShared<T>` is | Shared ownership plus a built-in lock, in one wrapper, matching the built-in mutability of `Shared<T>`. `Mutex` and `RwLock` stay for standalone use. `SyncShared` becomes creatable in every tier. |
| **A17** | Task failure and cancellation | A panic inside a task is captured and returned as an error when the task is awaited or joined. A detached task that nobody awaits reports the failure loudly. Cancellation is cooperative: checked at each `await` and by an explicit check in long loops. A failing task in a scope cancels its siblings. |
| **A18** | `async` methods in traits | Allowed, and `dyn`-compatible through automatic boxing of the returned task (**against the recommendation**, which was not `dyn`-compatible in v1). |
| **A19** | Syntax for lock guards and scopes | `using` blocks. The `using` cleanup is built first. |
| **A20** | Atomic memory orderings | Sequentially consistent by default, with an optional explicit ordering. |
| **A21** | Channel flavours | Multi-producer multi-consumer, bounded and unbounded. `select` is added later. |

---

### AS2 decisions (2026-11-17)

- An async function is written in the C# form, `async fn f() Task<T>`, with a body that returns
  `T`. A task is awaited at most once. The cleanup trait that `using` calls is `Dispose`. These are
  items 2 (signature part), 4 and 5 of section 5, as recommended.
- With no result, an async function is written bare: `async fn run()` means `Task<void>`
  (**against the recommendation**, which was an explicit `Task<void>` and an error for a bare
  `async fn`). Cost: two spellings of one type are accepted, and only functions with a result show
  the task in their signature.
- `await` outside an async function or block is an error in every tier, as recommended.
- `async { ... }` blocks are built in AS2 (**against the recommendation**, which was an explicit
  error until a later slice). Cost: a flag on the lambda node that every pass has to respect,
  closure capture rules applied to tasks, and the sendable rule at AS4 has to cover them.
- Settled without a question: methods in an `impl` or `extend` block may be async; `async` on a
  trait method or on a method of a trait impl was `PARSE-004` until AS7 (section 2.7); a task that is never
  awaited does nothing and is not reported; `async fn main` is allowed and run to completion,
  because with `await` limited to async code and no spawn before AS3, nothing else could start an
  async function from a synchronous `main`.

### AS1 decisions (2026-11-18)

- A `using` binding may hold a value of any type, and the cleanup runs only when the type of the
  value implements `Dispose` (**against the recommendation**, which was an error for a type without
  `Dispose`). Cost: section 3. The cleanup method is `fn dispose(self) void`, and the cleanup also
  runs when a panic unwinds through the block, both as recommended. These are the AS1 row of
  section 7 and item 5 of section 5.
- Settled without a question:
  - `Dispose` is a prelude trait written in Ubel source and `@tier(low)`, like the other prelude
    traits. The body of a `dispose` is therefore LOW-tier code (a `List` cannot be built in it,
    `TIER-009`), and a `using` block in any tier may call it. It cannot be derived (`TYPE-116`).
  - Several bindings in one `using` are cleaned up in reverse order of declaration. A binding whose
    initializer fails, and every binding after it, is never cleaned up. The bindings before it are.
  - The cleanup runs on every way out of the block: the end, `return` (its value is computed
    first), `break`, `continue`, `fail` and a panic. The `defer` expressions of the body run before
    the cleanup.
  - The value cleaned up is the one the binding was initialized with. Assigning to a `let mut`
    binding inside the block does not change what is cleaned up.
  - A `Unique<T>` is looked through, so its `T` is cleaned up. A `Shared<T>` or a `SyncShared<T>`
    is not, because it is one of several owners and no one block is where the value ends.
  - Every cleanup runs even when one of them panics. A panic that is already on its way out is
    kept. Otherwise the first panic raised by a cleanup replaces whatever the block was leaving
    with (a `return`, a `break`, a `fail`).
  - The interpreter finds the cleanup by the trait name `Dispose`, as it finds `Display` and
    `Clone`, so a program that declares its own trait `Dispose` gets that trait used.
  - A `using` block in an `async` function cleans up after the awaits inside it.
- Known gaps, recorded in `docs/PARKED_IDEAS.md`: a binding moved out inside the block is still
  cleaned up at the end, `fail` is accepted in a function that is not fallible (so a `dispose` can
  fail at run time), and the native backend reports `using` as unsupported.

### AS7 decisions: async methods in traits (2026-12-20)

- Decided with the user on 2026-12-20, in one round of questions (each answer is the recommended one):
  - A task that an async trait method returns may be given to `Task.spawn` and `s.spawn` through a bound or a
    `dyn` when the receiver, the arguments and the result are `Send`. A type parameter says so with a `Send`
    bound and a `dyn` with `Send` among its traits (`trait Job: Send`), so no new syntax was needed.
  - An impl of an async trait method has to be written `async` too, an exact match in both directions.
  - The note at the call site of a boxed `dyn` task in LOW (section 2.7) is left to the native backend work,
    because no warning or note severity exists yet and the interpreter boxes nothing.
- What is built:
  - The parser accepts `async fn` on a trait method signature (`MethodSig.is_async`), on a default method and
    on a method of a trait impl. `PARSE-004` is no longer raised for any of these.
  - The signature of an async trait method is written as for a function, `async fn run(self) Task<int>`. A call
    has the type `Task<int>` and a bare `async fn run(self)` is `Task<void>`. A declared result that is not a
    task is `TYPE-144`, reported at the method name.
  - `MethodShape` carries `is_async`. It is compared when an impl is checked against its trait and it is part of
    the printed shape (`expected `async fn(self) Task<int>`, found `fn(self) Task<int>``), so a mismatch in
    either direction is `TYPE-125`.
  - A call that resolves to an async trait method is marked as an async call where it is resolved: through a
    bound or a `dyn` (`call_through_bounds`), as a qualified call `Job.run(a)`, and on a built-in receiver
    (`5.twice()`). A call on a named type finds the method through `async_methods`, which the impl check fills
    for every async method of a trait that the type implements, default methods included. The provenance rule of
    `task_send.rs` then reads the call like a call of an async function: the receiver, the arguments and the
    result are the inputs.
  - `TYPE-147` names a type parameter as written (`T`) and not by its position. When the part that is not `Send`
    is a type parameter or a `dyn`, the suggestion names a `Send` bound or a `Send` supertrait instead of
    `impl Send` for a struct (`TaskNotSend.bound`).
  - The object-safety rule (S6) needed no amendment: `Task<T>` does not mention `Self`, so an async method does
    not make a trait un-`dyn`-able, and a result that does (`Task<Self>`) is still `TYPE-138`.
  - The interpreter needed no change. A method is found from the value's own type and an async method builds a
    cold task, so a `dyn` call boxes nothing.
- Settled without a question (each can be changed):
  - A default method of a trait may be `async`.
  - An async method keeps the tier its trait gives it, as every method does, and an impl matches it (S4).
  - There is no `dyn Job + Send`. A `dyn` is `Send` only through the traits of the trait object, so a trait whose
    `dyn` tasks are spawned names `Send` as a supertrait, and every impl of it needs an `impl Send`.
  - A task that a plain function returns is still not known to be `Send` (AS4b). Only the call that builds the
    task in the function that spawns it is followed, which is also the case for an async trait method. AS7 adds
    no spelling for a `Send` task in a signature.

### AS6 decisions: scopes, cancellation and failure capture (2026-12-16)

- Decided with the user, in two rounds of questions on 2026-12-16 (each answer is the recommended one unless
  marked):
  - Failure typing is `Task<User!>`. A `fail` of a task reaches the awaiting code as a `fail`, a panic is
    re-raised at the await, and `t.capture()` hands a captured panic back as a failure that carries the
    message. `Task<User>!` stays `TYPE-144`.
  - `Task.scope()` gives structure and borrows: a task of a scope may borrow shared data of a `Sync` type from
    the block. *Against the recommendation of structure only.*
  - Cancellation reaches the `await`, the `Task.cancelled()` check and the blocking waits (a channel, a lock, a
    `Condvar`, a `Semaphore`, a `Barrier`, a timed receive and a `join`).
  - A borrow into a task of a scope is a snapshot copy in HIGH, as every task boundary is. Sharing without a copy
    is for MID and LOW and for a native backend that can prove it safe; the interpreter always copies, which is
    exact because `Sync` data is only read through a borrow.
  - The check that keeps the block from changing borrowed data is a dedicated lexical check with the same rule in
    every tier, not an extension of the LOW borrow checker.
  - AS6 is built as one slice. *Against the recommendation of three slices.*
- What is built:
  - `Task.scope()` gives a `Scope` (`SyncKind::Scope`, which cannot be written as a type and is neither `Send`
    nor `Sync`) and has to initialize a `using` binding (`TYPE-156`). `s.spawn(task)` gives the task back and
    records it in the scope, `s.cancel()` cancels the scope, `t.cancel()` cancels a running task,
    `Task.cancelled()` asks the running task, and `t.capture()` gives `Task<T!>`.
  - `interpreter/cancel.rs` holds the `CancelToken`: a flag and the token above it. A task of a scope has the
    token of the scope as its parent, and the token of a scope has the token of the task that opened it as its
    parent, so cancelling a task cancels the scopes it opened and the tasks in them. A task started with
    `Task.spawn` has no parent. `Signal::Cancelled` unwinds like a panic and runs `using` cleanups.
  - `park_until` and `park_until_deadline` return `Err(Cancelled)` when the task is cancelled while it waits, and
    a condition that holds wins over a cancellation that arrives with it. Every wait site undoes what it
    registered before it parks: a cancelled writer leaves `writers_waiting` and wakes the readers it held back,
    a cancelled barrier waiter leaves the round, a cancelled `Condvar` waiter leaves the queue and a notification
    that came in meanwhile is kept, and a cancelled `cv.wait(g)` takes its lock again, with cancellation
    suppressed, before it unwinds.
  - The end of a `using` block that binds a scope waits for every task of the scope with cancellation
    suppressed, runs the tasks that no worker has taken yet when the waiting thread is a worker, and raises the
    first failure or panic that no `await` took, by the order of the spawns.
  - A task that is cancelled before a worker starts it never runs and ends as cancelled.
  - A `SlotRef` in the handle reports the failure of a task whose handle was dropped without an `await`
    (`interpreter/detached.rs`), to the error output or to the reporter a host sets.
  - `scope_borrows.rs` reads the block of a scope in order: a place that an `s.spawn(..)` borrows may not be
    written to or borrowed mutably until the block ends, and a spawn inside a loop lends from the start of the
    loop.
- Settled without a question (each can be changed):
  - The name is `capture`, and not `catch`, which is the keyword of `try { } catch`.
  - Awaiting a cancelled task raises the cancellation in the awaiting task, silently. A scope absorbs the
    cancellation of its own tasks, or raises the failure that caused it. Where nothing absorbs it, `main` ends
    with an error that starts with `cancelled:`.
  - A task of a scope that fails or panics cancels the tasks beside it, and a block that ends in a failure, a
    panic or a cancellation cancels the tasks it started.
  - A failure that an `await` took is not raised again at the end of the block.
  - A borrow goes into a task only where the task is built, `s.spawn(work(&x))`, as `&x` and not `&mut x`, and
    with a `Sync` type. A task built earlier that carries a borrow is `TYPE-147`, so every loan is written in
    the arguments of a spawn.
  - The new diagnostics are `TYPE-156` and `TYPE-157`, and not a `BORROW` code, because the check lives in the type
    checker. `TaskNotSend` has a `scoped` flag that words `TYPE-147` for `s.spawn`.
  - The report of a task that nobody awaited goes to the error output as `a task panicked and nobody awaited it:
    ...` or `a task failed and nobody awaited it: ...`. The reporter is set for the whole process.
  - A worker that joins a task that is still running now waits through `park::park_until`, so the wait is counted
    for the extra workers of AS5f. Before it waited directly through the executor and was not counted, against
    the text of AS5f. The thread that runs `main` still parks through the host every time.
  - A task that no worker had started and that a `join` runs inline is part of the task that runs it, so
    cancelling that task cancels it too (`CancelToken::joined`, a token with two parents: its own and the one
    of the runner). A task that another worker starts has no runner and stays detached. Found by a mutation
    test: before, a cancelled task that joined a task nobody had started ran it inline and could not be
    cancelled, so the program hung at one worker.

### AS5f decisions: a task that waits does not hold the program back (2026-12-15)

- Decided with the user: the method that Rust uses is the one to use for a worker that has to block (the
  answer of 2026-12-13, "clearly rust has an equivalent, use what method it uses"). The model is the
  `block_in_place` of tokio. Its numbers were taken as defaults, and the user was told which ones come from
  tokio and that they can change.
- Built:
  - `Executor::start_extra_worker()` (default `false`): the pool asks the host for one more worker, which runs
    `Lend::worker` with an index of `Lend::workers()` or more. `DefaultExecutor` starts it on a thread of its
    scope through a manager thread (`ubel-worker-manager`), named `ubel-worker-<index>`, with the stack of the
    other workers.
  - `park::Blocking` (`begin` and `end`): a thread that is a worker of a pool attaches the pool, and
    `park_until` and `park_until_deadline` tell it when a task is about to wait (a condition that already holds
    is no wait). The idle wait of a worker with no task goes through the executor directly and is not
    counted, and the main thread has no pool attached, so it is never counted.
  - `PoolShared` counts the tasks that wait (`blocked`) and the extra workers (on their way, and running).
    With `N` workers asked for, `N + extras - blocked` can run, so another is asked for when
    `blocked > extras`, a task is queued, the cap is not reached and the host has not refused. The check runs
    when a task begins to wait and when a task is queued.
  - An extra worker that finds nothing to do for the whole keep-alive retires. The check and the drop of the
    count are one step under the queue lock, so a task queued just then sees the true count. Workers asked for
    at the start never retire.
  - Defaults from the blocking pool of tokio: at most 512 extra workers (`PoolLimits::extra_cap`, and 0 turns
    the growing off) and 10 seconds of idle time (`PoolLimits::keep_alive`). No flag or environment variable
    sets them. AS5f adds no diagnostic.
- Settled without a question (each can be changed):
  - Growing is lazy: no worker is started for a task that waits while nothing is queued. The first task
    queued behind a waiting one, or the next wait with one queued, starts it.
  - `--workers` and `UBEL_WORKERS` are the number of workers able to run: a worker whose task waits is not
    counted against it while it waits.
  - A host written before has no extra workers (`start_extra_worker` answers `false`), and the pool then
    behaves as it did before AS5f. A host that grows brings its own `start_extra_worker`.
  - An extra worker has an interpreter of its own, so a `static` that holds a collection is one more copy for
    it, as for every worker (AS3a).
  - The thread of an extra worker has the stack of the others, 128 MiB of address space, so the cap of 512
    reserves 64 GiB of it. Address space is not memory until it is used.

### AS5e decisions, part 2: try and timed locks, and AsyncMutex (2026-12-13)

- Decided with the user:
  - The try and timed forms go on all three locks, `Mutex`, `RwLock` and `AsyncMutex`, with the current
    naming (as recommended): `m.try_lock()` and `m.lock_timeout(d)`, `rw.try_read()`, `rw.try_write()`,
    `rw.read_timeout(d)` and `rw.write_timeout(d)`. The `parking_lot` naming (`try_lock_for(d)`) was the
    alternative.
  - The lock of an `AsyncMutex` is taken as `using let g = await m.lock() { ... }` and its guard is
    `AsyncMutexGuard<T>` (as recommended). A guard that is a `MutexGuard<T>` exempted from `TYPE-154` was the
    alternative.
  - `using let g = m.try_lock() { ... }` runs its body only when the lock was taken, with no else block and no
    optional guard in the body (decided with part 1).
  - Worker starvation: the answer "use what rust does" was read in AS5d as keeping the pool. The user
    corrected the reading: Rust has an equivalent, and the method it uses is the one to use. Tokio has two.
    `block_in_place` hands the other tasks of a worker to a new thread before the task blocks, so the number
    of workers that can run stays the same. `spawn_blocking` sends blocking work to a separate pool that grows
    on demand, up to 512 threads by default, and ends an idle thread after 10 seconds by default. The waits of
    Ubel are built in and not marked by the programmer, so the `block_in_place` model fits: the pool starts a
    replacement worker when a worker is about to park in a wait that is not satisfied yet. This is its own
    slice, AS5f, after part 2. The sequencing, and the cap and the idle time taken from tokio, are open to
    change.
- Settled without a question (each can be changed):
  - A `try_*` or `*_timeout` call that did not get the lock gives a guard that was not taken, and not `null`.
    The guard has the type of the guard of `lock()`, so no optional type shows up anywhere. The call has to be
    the initializer of a `using` binding like `lock()` (`TYPE-152`), and the `using` that binds a guard that was
    not taken runs no body, so inside the body the guard is always held.
  - With several bindings in one `using`, the first that gets nothing ends the statement, and the guards taken
    before it end as they would after the body.
  - A `try_*` call on a lock that the same task holds gets nothing, as in Rust. A `*_timeout` call on such a
    lock is the "already locked by this task" error of `lock()`, because the wait could only end at the deadline
    with nothing gained.
  - A `try_*` call, and a timed wait that is already due, take a lock that is free. A timed wait looks at the
    lock once more at its deadline. A writer that gives up leaves the count of waiting writers and wakes the
    readers it was holding back.
  - A timeout takes exactly one `Duration` (`TYPE-101` for another type, `TYPE-102` for the wrong count), a
    `try_*` takes none, and a form that another lock has is `TYPE-104` (`try_read` on a `Mutex`). AS5e part 2
    adds no diagnostic.
  - `AsyncMutex.new(v)` needs a `Send` value (`TYPE-151`). `m.lock()` and `m.lock_timeout(d)` of an `AsyncMutex`
    give a task (`Task<AsyncMutexGuard<T>>`, a `TaskState::Lock` in the interpreter) that takes the lock when it
    is awaited, and the clock of a timeout starts at the `await`. `m.try_lock()` is a plain call. The `await`
    has to be the initializer of a `using` binding (`TYPE-152`, with `await` in the help). Leaving the `await` out
    leaves a `Task` where a guard is needed, which shows up as `TYPE-114`. The lock task cannot be spawned
    (`TYPE-147`).
  - The guard of an `AsyncMutex` is the one guard that may stay held across an `await`, so `TYPE-154` does not
    apply to it. It is not `Send`, and a `Condvar` waits with a `MutexGuard` only, so `cv.wait(g)` with an
    `AsyncMutexGuard` is `TYPE-101`.
  - In the interpreter an `await` of a task that was never spawned runs it on the current thread, a spawned task
    is joined, and the owner of a lock is tracked by thread. A task that awaits a lock it already holds, directly
    or through an awaited inner task, gets the "already locked by this task" error and not a hang. A spawned task
    that needs a lock that its awaiter holds while it joins the task is a deadlock that nothing detects.

### AS5e decisions, part 1: time and the timed waits (2026-12-10)

- Decided with the user:
  - AS5e is cut into two slices: this one, time (`Duration`, `Instant`) with the timed waits
    (`acquire_timeout`, `wait_timeout`, `recv_timeout`), and then locks (`try_lock`, lock timeouts) with
    `AsyncMutex<T>`.
  - The time types are `Duration` and `Instant` both, not `Duration` alone and not a plain count of
    milliseconds.
  - A `Duration` is unsigned as in Rust: a result below zero is a run-time panic (as recommended).
  - The async-aware lock is named `AsyncMutex<T>` (as recommended). It comes in part 2.
  - `using let g = m.try_lock() { ... }` runs its body only when the lock was taken (as recommended). It
    comes in part 2.
- Settled without a question (each follows Rust, and each can be changed):
  - `Duration` and `Instant` are plain values of 64 bits of nanoseconds, copied like an `int`, `Send` and
    `Sync`, valid in every tier, and they take no type argument. They are types of the checker
    (`SemaType::Duration`, `SemaType::Instant`) and values of the interpreter (`Value::Duration`,
    `Value::Instant`), not sync objects, so a struct, a list or a channel can hold them.
  - Constructors: `Duration.secs(n)`, `.millis(n)`, `.micros(n)` and `.nanos(n)` with `n` an `int` of at least
    0 (below 0, or longer than 64 bits of nanoseconds, about 584 years, is a run-time panic), and
    `Duration.zero()`. `Instant.now()` reads a monotonic clock that counts from the start of the program.
  - Methods: `as_secs()`, `as_millis()`, `as_micros()` and `as_nanos()` (whole units, as an `int`),
    `as_secs_double()` (a `double` with the fraction), `is_zero()`, and `elapsed()` on an `Instant`. The
    `elapsed()` of an `Instant` that is still ahead of the clock is 0, not a panic.
  - Operators: `Duration + Duration`, `Duration - Duration`, `Duration * int`, `Duration / int`,
    `Instant + Duration`, `Instant - Duration`, `Instant - Instant` (a `Duration`), and `==`, `!=`, `<`, `<=`,
    `>` and `>=` on two of the same type. An `Instant` minus a later `Instant`, or minus a `Duration` that goes
    before the clock started, is a panic like a `Duration` below zero, and so are a division by 0 or by a
    negative count and a negative factor. `int * Duration` does not exist. Any other operator on the two types
    is `TYPE-139`, and an operand of the wrong type is `TYPE-101`.
  - A print shows a `Duration` in the largest unit that fits (`1.5s`, `250ms`, `10us`, `5ns`, `0ns`) and an
    `Instant` as the time since the clock started (`Instant(+12.5s)`).
  - The timed waits: `s.acquire_timeout(d)` gives a `bool` (true when a permit was taken),
    `cv.wait_timeout(g, d)` gives a `bool` (true when notified, false when the time ran out; the lock is taken
    again and the guard refreshed either way), and `c.recv_timeout(d)` gives a `T?` (null when the time ran out
    and when the channel is closed and empty; `is_closed()` says which). A permit, a value or a notification
    that is there when the time is up, or a time of 0, is still taken. A wait lasts at least as long as asked,
    and how much longer is up to the scheduler.
  - The `Executor` trait gets `park_until_deadline(ready, deadline)`, which gives `true` when the condition held
    and `false` when the time ran out. It has a default that polls every millisecond, so that a host written
    before AS5e keeps working, and the default executor overrides it with a timed wait on its condition
    variable. `park::park_until_deadline` is what the timed waits call.
  - A `CondvarCell` is now a queue of waiters, one flag each, and no longer two counters: a waiter that gives up
    has to leave the queue, or a later `notify_one` would go to a task that is gone. `notify_one` takes the
    oldest waiter off the queue and `notify_all` takes them all. A waiter whose time ran out takes itself off,
    or finds that a notification had already taken it off and counts as notified.
  - AS5e part 1 adds no diagnostic.
  - There is no `Task.sleep(d)` yet: nothing asked for one, and the timed waits cover waiting for something.

### AS5d decisions (2026-12-09)

- Decided with the user:
  - `cv.wait(g)` works in place (as recommended): it puts the changes of the guard back, lets the mutex go,
    waits, takes the mutex again and refreshes the guard, so every handle to the guard shows what other
    tasks put in meanwhile. A `wait` that returns the guard and a `wait_while` form were the alternatives.
  - A `Semaphore` takes and gives permits with plain `acquire()` and `release()` and an `int` count (as
    recommended). A permit that `using` releases was the alternative.
  - `Barrier.wait()` gives a `bool`, `true` for one task per round (as recommended, as in Rust), and
    `Barrier.new(n)` with `n` below 1 is a run-time panic (as recommended), as `Channel.bounded(0)` is.
  - Worker starvation was answered with "use what rust does", and is read as: keep the pool and document
    the hazard. The pools of Rust do not make up for a worker that waits (the documentation of rayon warns
    against blocking inside a pool), and tokio adds a thread only when asked, through `block_in_place` and
    `spawn_blocking`. A host that wants that supplies an executor (AS3b). The options offered were to
    document it and keep the pool, to start one more thread when every worker waits, and to run queued
    tasks while a worker waits. If the intent was the second, it can be added with AS5e. The user corrected the reading on 2026-12-13: see the AS5e part 2 decisions above. AS5f built it, as `block_in_place`.
- Settled without a question:
  - `Condvar`, `Semaphore` and `Barrier` take no type argument and hold no value of the program, so each
    is `Send` and `Sync` with no condition and can be made in every tier. They are shared handles, as a
    lock is. `SyncKind::arity` is 0 for the three, which the type table was prepared for.
  - AS5d adds no diagnostic. A `wait` with a value that is not a `MutexGuard` is `TYPE-101`, and a wrong
    argument count, a method that does not exist and a type argument are `TYPE-102`, `TYPE-104` and
    `TYPE-108`.
  - `Condvar` has `wait(g)`, `notify_one()` and `notify_all()`. A waiter joins the queue of waiters while it
    still holds the mutex, so a notification sent the moment the mutex is free is not missed. `notify_one`
    releases the oldest waiter, `notify_all` releases every task that waits now, and a notification with
    nobody waiting is lost, as in Rust. `wait` returns only after a notification, but another task may
    take what the notification was about before the waiter has the mutex again, so a program checks its
    condition in a loop. Only a `MutexGuard` can wait: a guard of a `RwLock` is refused. A condvar is not
    tied to one mutex.
  - `Semaphore.new(n)` takes an `n` of at least 0 (below 0 is a run-time panic). `release()` may take the
    count above `n`, and a permit is not tied to the task that took it. Two methods beyond what was asked:
    `try_acquire()` (never waits, `bool`) and `available()` (`int`).
  - A `Barrier` is reusable: once a round is over the next `n` calls make the next round, which is what a
    frame lock-step needs (2.9). The last task to arrive does not wait.
  - A print shows `Condvar(2 waiting)`, `Semaphore(2 available)` and `Barrier(1 of 3 waiting)`.
  - A wait holds a worker thread, so a `Barrier` for `n` tasks needs `n` of them when all `n` are tasks.
    Since AS5f the pool starts extra workers for that: three tasks at a barrier of 3 finish at any worker
    count. The main thread is a party that needs no worker.
  - Timeouts (`wait_timeout`, a timed `acquire`) need the time type and wait for AS5e.

### AS5c decisions (2026-12-08)

- Decided with the user:
  - A channel ends with an explicit `close()` (as recommended). One handle type is shared by every sender
    and every receiver, so the channel cannot count its senders and end by itself.
  - `recv` on a channel that is closed and empty gives `T?`, nothing at the end (as recommended). `T!` and a
    panic were the alternatives.
  - `send` on a closed channel returns `false` and queues nothing (as recommended).
- Settled without a question:
  - `Channel.new()` holds any number of values and `Channel.bounded(n)` at most `n`. A `send` on a full
    channel waits through the executor until a receiver makes room or the channel is closed. A capacity
    below 1 is a run-time panic: a channel of no places would need a sender and a receiver to meet, which a
    queue cannot give.
  - A `Channel<T>` is a shared handle, as a `Mutex<T>` is: a clone, a field or a send to a task reaches the
    same queue. It is `Send` and `Sync` when `T` is `Send`, and can be made in every tier. What goes in is
    copied as plain data and each receiver builds its own copy. A value that is not `Send` is `TYPE-155`
    where its type is known, and a panic where it is not.
  - The methods are `send`, `recv`, `try_recv` (never waits, `T?`), `close`, `len` and `is_closed`. Closing
    twice is fine, and what was queued before the close can still be received.
  - `recv` gives `null` for nothing, so an element type that is optional itself cannot be told from the end
    of the channel by `recv` alone; `is_closed` and `len` can.
  - A print shows `Channel(2 queued)` and `Channel(2 queued, closed)`.
  - A wait parks through the executor and holds a worker thread of the default pool, as every other wait
    does. Since AS5f the pool starts an extra worker when a task is queued and every worker able to run is
    held by a task that waits, so tasks that wait on one another no longer need a worker each.
  - Timeouts need a time type and wait for AS5e. `select` stays parked.

### AS5b decisions (2026-12-03)

- Decided with the user:
  - The contents are reached through a guard by a field, an index and a method of `T` (each looks
    through the guard, as through a `Unique<T>`), and `*g` is the whole value: `let v = *g` reads it,
    `*g = v` and `*g += 1` change it (as recommended).
  - A panic that unwinds through a `using` block that holds a guard discards the changes made under it,
    and there is no poisoning (as recommended). It is the rule of a method called through a
    `SyncShared`.
  - The guard types are `MutexGuard<T>`, `RwLockReadGuard<T>` and `RwLockWriteGuard<T>`, as in Rust. The
    recommendation was `ReadGuard` and `WriteGuard`. The cost is longer names in the signature of a
    helper that takes a guard.
- Settled without a question:
  - A `Mutex<T>` and a `RwLock<T>` are shared handles: a clone, a field or a send to a task reaches the
    same lock. They are `Send` and `Sync` when `T` is `Send`, and can be made in every tier. A guard
    is neither `Send` nor `Sync`.
  - The calls are methods of the handle, `m.lock()`, `rw.read()` and `rw.write()`. They cannot hide a
    method of `T`, because the methods of `T` are reached through the guard and not through the lock.
  - The lock is a state, not an operating-system guard, because it is held across statements and calls
    (`interpreter/lock.rs`). A `Mutex` is 0 or 1, a `RwLock` is 0, a count of readers or -1 for a writer,
    taken by a compare-exchange. The contents are plain data (`Sent`) behind an ordinary mutex that is
    held only to read or replace them. A lock that is taken parks the caller through the executor, the
    waiters are counted, and letting go clears the owner, frees the state and wakes when someone waits.
  - A thread that asks for a lock it holds is told, as for a `SyncShared`: a second `Mutex` lock, a second
    write lock, a write lock while it holds a read lock, a read lock while it holds the write lock. A
    thread that holds a read lock may take another. A `RwLock` prefers writers: a reader that arrives while
    a writer waits waits behind it, unless the thread already holds a read lock, which would wait for a
    writer that waits for it.
  - A guard is its own kind of value, `Value::Guard`, of the thread that took the lock, and `send::encode`
    refuses it. It holds a private copy of the contents, built when the lock was taken. A read guard
    never writes, and a write through one is `TYPE-153`, also when the guard is kept in a field, a list, a dictionary or a tuple. `*g` is a deep copy, so changing what was read
    does not change the guard's copy, while a field or a method works on the copy itself.
  - The guard ends when its `using` block ends (`eval_using` calls it, as it calls `dispose`): a `Mutex` or
    write guard puts its copy back and lets the lock go. A `return`, `break`, `continue` or `fail` keeps the
    changes. A panic discards them. A copy that cannot be put back (a closure was stored in it) is a panic
    that says so, and the lock is still let go. A guard that is dropped without ever ending lets the lock
    go and keeps nothing, so a lock is never held for good by a guard nobody can reach.
  - A guard that is used after its block is a run-time panic that says it has ended. The type checker
    does not follow a guard out of its block.
  - `m.lock()`, `rw.read()` and `rw.write()` have to be the initializer of a `using` binding (`TYPE-152`),
    because a guard bound any other way would never end. A guard may not be live across an `await`
    (`TYPE-154`), by the lexical rule: an `await` inside the block, not one in a closure or an async
    block written inside it.
  - `Mutex.new(v)` and `RwLock.new(v)` need a `Send` value (`TYPE-151`), as `SyncShared.new` does.
  - `try_lock`, `try_read`, `try_write` and the lock timeouts came with AS5e part 2, after the time type.
  - A `using` can bind several guards, each with its own `let`: they end in the reverse order.
  - A statement that starts with `*g` continues the line before it, because statements need no
    terminator, so the line before ends with `;`. This is how the parser has always read a line that
    starts with `*`.

### AS5a decisions (2026-11-30)

- Decided with the user (every recommendation accepted):
  - The enum of memory orderings is `MemoryOrder`, with `Relaxed`, `Acquire`, `Release`, `AcqRel` and
    `SeqCst`. The prelude's `Ordering` (`Less`, `Equal`, `Greater`) is taken.
  - `a.compare_exchange(expected, new)` gives a `bool`, true when it swapped.
  - After AS5a, the next slice is `Mutex`, `RwLock` and the guards.
- Settled without a question:
  - AS5 is delivered in slices, as AS3 and AS4 were. AS5a is the plumbing and the simplest primitive:
    waiting through the executor and `Atomic<T>`. After AS5b (`Mutex`, `RwLock`, guards) the order is
    `Channel`, then `Condvar`, `Semaphore` and `Barrier`, then the async-aware lock and timeouts. Only
    AS5b was chosen by the user.
  - One `SemaType::Sync { kind, args }` and one `Value::Sync(Arc<SyncObject>)` carry every built-in
    synchronisation type. A later slice adds a `SyncKind` and a `SyncObject` variant and no new variant
    of the two big enums, so the type checker and the interpreter gain no new match arms.
  - Waiting goes through the executor (`interpreter/park.rs`). The executor of the run is attached to
    each thread that runs Ubel code, the workers and the thread that runs `main`, and `park::park_until`
    and `park::wake` reach it. A waiter raises the counter of the object it waits on before it looks at
    the condition, and whoever changes the state reads the counter after the change, so a wake is
    never missed and an object with no waiter costs a load. A thread with no executor (a program that
    spawns nothing, a plain test) waits by yielding. A host that runs Ubel code on a thread it started
    itself calls `park::attach` on it.
  - The lock of a `SyncShared` is the first user: a contended lock parks the waiter, the holder clears
    the owner, lets the lock go, and wakes when someone waits. This closes the deviation that AS4c
    recorded. The same-handle check is still by thread.
  - `Atomic<T>` holds an integer of any width or a `bool` (`TYPE-149` for anything else), in every
    tier. The value is the bits of one `AtomicU64`, sign- or zero-extended, and every operation is one
    sequentially consistent step, a read-modify-write being a `fetch_update`, so a narrow width is
    atomic and wraps at its own size.
  - The methods are on the handle: `load`, `store`, `swap`, `compare_exchange`, and `fetch_add`,
    `fetch_sub`, `fetch_min`, `fetch_max`, `fetch_and`, `fetch_or`, `fetch_xor`, which give the value
    before. A `bool` has the last three only. An atomic has no methods of the value it holds that could
    be hidden, so these are methods and not calls on the namespace as `SyncShared.load` is.
  - A `MemoryOrder` is an optional last argument, and leaving it out is `SeqCst`. The interpreter
    runs every ordering as `SeqCst`, which satisfies all of them, and checks the one it is given: a
    load has no `Release` or `AcqRel`, a store no `Acquire` or `AcqRel`. A written `MemoryOrder.X` is
    `TYPE-150` when the compiler can see it, and a panic when the ordering came from a variable.
  - A handle is shared when it is cloned, put in a struct or sent to a task, and equality and hashing
    are by object. `Atomic<T>` is `Send` and `Sync`. A `SyncShared` whose contents hold an atomic hands
    out copies that hold the same atomic.
  - `MemoryOrder` is a prelude enum, so it is `Send` with no `impl`, and a program that declares its
    own `MemoryOrder` keeps it.
  - The messages of `TYPE-148` and `TYPE-149` show an integer literal that nothing has settled as `int`.

### AS4c decisions (2026-11-29)

- Decided with the user:
  - A `SyncShared<T>` is reached by a field (`w.n`, `w.n = v`, `w.n += 1`), by an index, by a method
    of `T`, and by three functions on the namespace: `SyncShared.load(w)` copies the contents out,
    `SyncShared.store(w, v)` replaces them, and `SyncShared.update(w, f)` hands a copy to `f` under
    the lock, keeps what it returns and returns it. The closure form was chosen against the
    recommendation, which was fields, methods, `load` and `store`, because a method of `T` is already
    one locked step. The cost is that user code runs under the lock: a closure that reaches the same
    handle is stopped by the third decision below, and a closure that waits for another task holds the
    lock while it waits.
  - A field is reached through `Unique<T>`, `Shared<T>` and `SyncShared<T>` alike, as a method
    already was (as recommended). Before AS4c, `w.n` on any of the three was typed as unknown by sema
    and panicked when the program ran.
  - A task that locks a `SyncShared` it already holds, from code that runs under the lock, gets a
    panic that says so, not a hang (as recommended).
- Settled without a question:
  - The backing is an `Arc` of a `Mutex` around plain data in the form a value takes when it crosses
    to a task (`Sent`), as decided on 2026-11-19. Every access builds a private copy of the contents
    in the interpreter that asks, works on it, and puts it back when it may have changed. A read is
    therefore always a copy: `let c = w.items; c.push(1)` does not change the contents. The cost of an
    access is the size of the contents.
  - A path through a handle (`w.items.push(4)`, `w.inner.n = 5`, `w[i] += 1`) is followed before it is
    read, so the whole path runs under the lock. When a copy holds another handle (`outer.inner.n = 5`),
    the lock of the outer cell is let go and the rest of the path runs under the lock of the inner
    one: one lock is held at a time.
  - `w.n += 1` is one locked step, and `w.n = w.n + 1` is two. A method of `T` called through the
    handle is one locked step on a private copy. What it changed is kept when it returns or fails
    with `fail`, and discarded when it panics. There is no poisoning.
  - `SyncShared.load`, `.store` and `.update` are calls on the namespace and not methods of the
    handle, so that they cannot hide a method of `T`. `update` is a common name for a method in a
    game, and `world.update(dt)` through a handle has to keep meaning that.
  - `SyncShared.new(v)` and `SyncShared.store(w, v)` need a `Send` value (`TYPE-148`), because the
    cell keeps plain data and a value that cannot cross to a task cannot be kept. A type that is not
    resolved yet at the call is let through, and the run time refuses what cannot be copied. A
    program that declares its own trait `Send` is not asked.
  - `TIER-014` stays for `Unique.new` and `Shared.new` and no longer applies to `SyncShared.new`.
  - A handle sent to a task is the same cell, not a copy. Equality and hashing are by cell, and
    `partial_cmp` orders the contents, taking one lock at a time. A static that holds a handle is one
    cell in every worker.
  - The cell records the thread that holds its lock, which is how a second lock by the same thread is
    found. Until AS5a a lock taken by another thread waited on an OS mutex; since AS5a it waits
    through the executor (see "AS5a decisions"). A fiber that parks while it holds a lock is reported
    as a second lock by any other fiber on its thread.
  - Printing a handle takes the lock without waiting for itself: a print under the lock shows
    `SyncShared(<locked>)`.
  - Indexing through `Unique`, `Shared` and `SyncShared` (sema already looked through them) works when
    the program runs, where it used to panic.
  - A program that put a struct without an `impl Send` into a `SyncShared` now needs one, which
    existing tests and fixtures were given where they did.
- Known gaps, recorded in `docs/PARKED_IDEAS.md`: two handles locked in opposite order by two tasks
  can still wait for each other, the cost of an access grows with the contents, and a change to what
  was read does not reach the cell.

### AS4b decisions (2026-11-27)

- Decided with the user:
  - A task is marked sendable by provenance, on expressions and on `let`-bound locals, and the type
    `Task<T>` does not change (as recommended; the AS4 round had worded it as a flag in the task
    type). The mark follows a `let`, a short declaration, a block, the branches of an `if` and the
    arms of a `match`. It is lost through a function return, a parameter, a field, a collection or a
    mutable variable, and such a task is refused with a reason that says it is not known to be `Send`.
  - A function declared in the program has a type of its own, `SemaType::Function { declared: true,
    .. }`, and is `Send`. A closure, and a function held in a parameter, a field, a mutable variable
    or a collection, is not (against the recommendation, which was to treat a named function passed
    directly as sendable and leave the type alone). The cost is a new field on every function type
    and the rules below that keep a closure from being typed as a declared function.
- Settled without a question:
  - `Task.spawn(task)` checks the task when it is spawned (`TYPE-147`), not when it is built, so a
    task that is only awaited is never asked and every type is as resolved as it will be. What is
    checked: the receiver of an async method (a value, not a type name), every argument of an async
    call, the names an `async { }` block mentions that were declared outside it, and `self`, and the
    result type. A type that is still unresolved counts as not known. There is one error for each
    spawn, naming the first value that fails.
  - An async function is recognised by the type of its callee, and an async method by the type of its
    receiver (or the type named, for a call with no receiver). Both are recorded where the function
    or the method is registered.
  - A mutable local cannot vouch for a task: `let mut t = work(1)` is refused. A `let` with a type
    annotation keeps the provenance of its value.
  - The `declared` flag is ignored by unification, and is kept from reaching anything that could be
    given a closure later. A variable never takes it up (it is dropped when an inference variable is
    bound, which covers generic arguments), a `let mut` binding drops it, an array, dictionary or
    tuple literal drops it from what it holds, and where two values meet (the branches of an `if`, the
    arms of a `match`) a declared function and a closure give the general function type.
  - The run-time check of AS3a stays as the backstop. A program reaches it only through an `unsafe
    impl Send`, and the tests of its messages are written that way.
  - A program that sent a user struct or an enum into a task now needs an `impl Send` for it. Two
    fixtures and six tests did, and were given one. A program that declares its own trait `Send` is
    not checked.
- Known gaps, recorded in `docs/PARKED_IDEAS.md`: a task cannot be followed through a function
  return, a parameter, a field or a collection, no spelling of a `Send` task exists for a signature,
  and a place that builds a mutable type from a function value in some way other than those above
  would let a closure in (none is known).

### AS4 decisions (2026-11-24)

- Decided with the user:
  - An `impl Send` or `impl Sync` is checked against the fields of its type, and a separate
    `unsafe impl Send` is trusted (the open question of the AS3 round). This is against the
    recommendation, which was checked only. The cost is the one recorded in section 3: a trusted
    impl can declare a struct that holds a `Shared<T>` sendable, a data race the compiler cannot
    see. It is written `unsafe impl`, so it can be found by searching.
  - Sema knows that a task is sendable through a send flag on the task type, computed where the
    task is built (an async call or an `async {}` block). `Task.spawn` accepts only a sendable task,
    and a task that is only awaited needs no `Send` (as recommended). This is AS4b, which tracks it as provenance instead of a flag in the type (see
    "AS4b decisions").
  - A `SyncShared<T>` takes its lock for each access until the AS5 lock types exist, and a compound
    assignment such as `s.n += 1` is one locked step (as recommended). `s.n = s.n + 1` is two locks
    and can lose an update. This is AS4c, built 2026-11-29 (see "AS4c decisions").
- AS4 is delivered in three slices: AS4a the marker traits, `unsafe impl` and the checked impls;
  AS4b the send flag and the `Task.spawn` check; AS4c the real `SyncShared`, with `TIER-014` lifted
  for it.
- Settled without a question in AS4a:
  - `Send` and `Sync` are prelude traits with no methods (`@tier(low)`, in `prelude.rs`). They are
    not in the derive list: `@derive(Send)` is `TYPE-116`.
  - `unsafe impl` is a new item form (`ImplBlock::is_unsafe`). It is accepted for `Send` and `Sync`
    only: an `unsafe impl` of any other trait, or of no trait, is `TYPE-146`. It is allowed in every
    tier.
  - A plain impl is checked against every field of a struct and every payload of every variant of
    an enum (`TYPE-145`), under the conditions the impl wrote on its parameters. Only the first
    failing part is named. A trusted impl is not checked.
  - A built-in type has both markers when its parts do, and no impl is accepted for one
    (`TYPE-129`), trusted or not. Numbers, `bool`, `char` and `string` have both. A tuple, an array,
    an optional, a fallible, a `List`, `Set`, `Queue`, `Stack`, `InlineList` and `Dictionary` have a
    marker when every part has it, `Sync` included. `Unique<T>` has what `T` has. `SyncShared<T>`
    has both when `T` is `Send`.
  - `Shared<T>`, every reference and ownership handle (`GcRef`, `ArenaRef`, `PoolRef`, `OwnedRef`),
    a borrowed view, a pool, a query, a function value and a task have neither. A function value is
    `Send` only when it is a function of the program, which has a type of its own ("AS4b
    decisions").
  - A user enum with no payload needs an impl like any other type, so the row of section 2.3 that
    treated it as copy is rewritten. The prelude's own `Ordering` has both without one.
  - A bound `T: Send` is read before wrappers are peeled, unlike the other prelude traits: a
    `Shared<int>` is not `Send` although its contents are, and the error names the type as written.
  - A program that declares its own trait called `Send` or `Sync` keeps it as an ordinary trait,
    as with every prelude name.
- Known gaps, recorded in `docs/PARKED_IDEAS.md`: `Sync` for a collection follows its elements, and no tool lists the
  `unsafe impl`s of a program.

### AS3b decisions (2026-11-21)

- Decided with the user: the executor interface is "the host lends threads or fibers". The runtime
  keeps the task queue and builds the interpreters; the host decides which threads or fibers run
  the worker loops and the program's own `main`, and how a waiting caller parks and wakes (item 3,
  as recommended; the alternative was per-task job submission, where the host runs one job for each
  task and never sees a worker loop). The worker count is set by the `--workers` flag of `ubel run`,
  by the `UBEL_WORKERS` environment variable when the flag is absent, and through the API
  (`Interpreter::set_worker_count`), as recommended. A worker that waits for a task blocks. If the
  task is still queued it runs it itself, and it does not run other queued tasks while it waits (as
  recommended).
- Settled without a question:
  - The interface is the `Executor` trait in `interpreter/executor.rs`: `run(Lend)`,
    `park_until(ready)`, `wake()` and `preferred_workers()`. A `Lend` carries the number of workers,
    the worker loop, a stop function and the program's `main`. A host starts that many workers
    (`lend.worker()(i)` on a thread or fiber each), calls `lend.run_main()` once on the calling
    thread, calls `lend.stop()` and returns when the workers have returned. `run` blocks, and the
    thread that calls it is the one that runs `main`. `run_main` panics if it is called twice.
  - `preferred_workers()` is an addition to the interface sketched in 2.8: a host that knows how
    many threads it owns says so. The count a run uses is the explicit setting, else the host's
    preference, else the logical cores minus one (at least one). Zero is a count: the program runs
    with no workers, the host is not called, and `Task.spawn` reports that there are none.
  - Every wait of the pool goes through the executor, the main thread's included. A worker with no
    task and a thread that awaits a spawned task call `park_until`; queuing a task, ending one and
    shutting the pool down each call `wake`. The pool has no condition variable of its own. The
    default executor parks callers on one condition variable and wakes all of them on each `wake`.
  - A host that cannot start a worker calls `stop()` for the ones it did start and returns an
    error. `main` has not run then, and the error text is the reason the program did not start. The
    default executor also stops the workers when `main` panics, so its thread scope cannot wait for
    ever.
  - `WORKER_STACK_BYTES` (128 MiB) moved from the pool to `stack.rs` and is documented as the
    minimum stack of any thread or fiber a host lends. Nothing checks it.
  - `--workers` belongs to `ubel run` alone. The flag wins over `UBEL_WORKERS`, also when the
    variable is not a number; an empty or blank variable counts as unset; a variable that is not a
    number is a usage error (exit code 2) that names it and its value.
- Known gaps, recorded in `docs/PARKED_IDEAS.md`: the stack a host gives a worker is not checked, the
  default executor wakes every parked caller on each wake, the executor sees no task, `run` blocks
  and the caller runs `main`, and the native backend has no executor.

### AS3a decisions (2026-11-19)

- Decided with the user: the interpreter keeps `Rc` inside each task, with a deep copy at the task
  boundary and a thread-safe backing for the shared payloads of later slices (item 1 of section 5,
  as recommended). The default pool has one worker fewer than the logical cores, at least one, with
  no pin or affinity settings, and an engine that pins threads brings its own executor (item 3, as
  recommended). `Task.spawn(t)` returns the same `Task<T>`, now running, which is awaited or joined
  with `join()` from synchronous code, and `join()` on a task that was never spawned runs it in
  place (item 7, as recommended). AS3 is sliced in two: AS3a is built, AS3b is the executor
  interface, a replaceable pool, the park hook and the worker-count setting. `Send` and `Sync` are
  explicit opt-in impls (item 6, **against the recommendation**, built in AS4, cost in section 3).
- Settled without a question:
  - A program that mentions `Task.spawn` runs inside a thread scope that holds the workers, and each
    worker owns an interpreter built from the same program, so a declared function has the same id
    in all of them. A program that never mentions `Task.spawn` starts no thread. Where there are no
    threads (`wasm32`, or a worker count of zero) `Task.spawn` is a run-time error that says so. A
    worker has a 128 MiB stack.
  - The copy at the boundary moved from AS4 to AS3a, because nothing can be passed to a task
    without it. It keeps what was shared inside one copy shared and rebuilds a cycle as a cycle. A
    value that is not plain data (`Shared`, a task, a `Pool`, a handle, a query, a
    closure) cannot be sent and is a run-time error that names its kind, until AS4b made it a
    compile-time one (`TYPE-147`; the run-time error remains for what a trusted `unsafe impl Send`
    lets through). A function declared in the program can be sent, a lambda cannot. A `SyncShared` is the one handle that
    is not copied: it is sent as the cell it is, and both ends reach the same contents (AS4c).
  - An `async { }` block carries the names it mentions that are bound in the code around it, found
    by name, which can be more than it uses. Constants and functions of the program are not
    copied, because every worker has them.
  - A task is awaited at most once, and `await` and `join` are the same thing for it. A worker that
    awaits a task that no worker has taken yet runs it itself, so a worker never waits for a thread
    that waits for it. The thread that started the pool only waits, so no task runs against the
    statics of the program.
  - A task that fails hands its failure value to the one that awaits it, and a panic arrives with
    its message. A task whose result cannot be sent panics with a message that says so.
  - A task sees the constants and statics as they were when the pool started. A write to a static
    from a task is a run-time error. The contents of a collection held in a static are a private
    copy in each worker, so a change to them is seen only by that worker, by later tasks on it too.
    A constant whose value cannot be sent (a closure) is not there in a task.
  - What a worker prints goes to the same output as the rest of the run, also when the output is
    captured.
  - `Task` is a builtin namespace, so the table behind `summon std.*` has to place it: it is the only
    member of a new `std.task` module. That grouping is a first cut (`docs/MODULE_DESIGN.md`, open
    questions), so it can move while no program depends on it. The locks and channels of AS5 are
    expected in `std.sync`.
- Known gaps, recorded in `docs/PARKED_IDEAS.md`: the entries a task makes in the function table
  are removed only when nothing was added after them, a scope or lock that outlives one `await` is
  not there yet (AS5, AS6), and the native backend has no threads.

## 1. Where things stand (probed 2026-11-14 on live master; async updated when AS2 landed, 2026-11-17, `using` when AS1 landed, 2026-11-18, threads when AS3a landed, 2026-11-19, the executor when AS3b landed, 2026-11-21, the marker traits when AS4a landed, 2026-11-24, the `Task.spawn` check when AS4b landed, 2026-11-27)

Each line was confirmed by running a program through `ubel check` or `ubel run`, or by reading
the source named.

**Async and tasks**

- `Task<T>` is a type in sema (`SemaType::Task`) and `await` is a unary operator typed by
  `unwrap_task`. `TYPE-106` is "`await` requires `Task<T>`".
- **A task can be built (AS2, 2026-11-17).** `async fn f() Task<int>` has the call type
  `Task<int>` and a body that returns `int`; a bare `async fn f()` is `Task<void>`; `async { }` is a
  `Task` over a block. A declared result that is not a task is `TYPE-144`. A call or a block builds
  a cold task and runs nothing.
- `async fn` and `await` are legal in every tier. `await` outside an async function or block is
  `TYPE-143`, and a plain lambda inside an async function is not an async context. `TIER-002`,
  `TIER-003` and the `PARSE-004` for `async fn` outside HIGH are retired. `async` on a trait method,
  or on a method of a trait impl, was `PARSE-004` until AS7 (section 2.7).
- The interpreter has a task value (`Value::Task`). `await` runs the task where it is awaited and
  marks it awaited, and a second `await` of the same task is a run-time error. The move checker
  tracks only LOW-tier `Unique` locals, so there is no compile-time error for a second `await` yet.
  `main` may be async and is run to completion. The native backend reports async functions, `await`
  and async blocks as unsupported.
- The earlier public tour wrote an `async fn` declared `Task<User>!` with a body returning the user;
  that example did not run when it was written. The Async guide now has examples that do.

**Synchronization and sharing**

- `Task.spawn` and `join` exist (AS3a, 2026-11-19). The pool runs on an `Executor` that a host can
  replace, and the worker count is a setting (AS3b, 2026-11-21). `Send` and `Sync` exist as marker traits
  that a type takes with a checked impl, and `Task.spawn` takes only a task that is `Send` (AS4a,
  2026-11-24, and AS4b, 2026-11-27). No `Mutex`, `Channel`, `Thread` or `Atomic` does (`NAME-001` for each).
- Until AS4c, `SyncShared.new` was LOW-only (`TIER-014` in other tiers) and `SyncShared` was backed by
  the same `Rc<RefCell<Value>>` as `Shared`. Since AS4c it can be made in every tier and is an `Arc`
  of a lock around plain data (see "AS4c decisions").
- A HIGH `List` is a shared reference: after `let b = a`, `b.push(2)` is visible through `a`.
  That is why a plain value cannot simply be handed to another task.
- `using` calls the `dispose` of each bound value whose type implements `Dispose` (AS1, 2026-11-18,
  see the AS1 decisions above). `with` is an allocator block only (`arena`, `pool`, `gc`, `heap`).

**Interpreter structure** (`crates/core/src/interpreter/`)

- Collections sit behind `Rc<RefCell<..>>`, so `Value` is not `Send`. A value crosses to another
  thread as a `Sent` (`interpreter/send.rs`), plain data with no `Rc`.
- `Interpreter<'ast>` is one mutable struct: the current `env` (replaced by a clone of the
  closure's environment on every call), the `functions` table (it grows at run time, because each
  lambda evaluated allocates an entry), `statics`, and `pool_capacity_stack`. Each worker thread owns an interpreter of its own
  (`interpreter/eval/spawn.rs`).
- The AST is read-only at run time. Interpolation holes are parsed at parse time, and the
  `arena` field of the interpreter is not used while a program runs.
- The only global state is the thread-local `OUTPUT_CAPTURE` (output capture for tests and the
  playground) and an atomic logger flag. A run with workers moves the capture into a buffer that
  the workers share, so what a worker prints is captured too.

**Native backend** (`crates/ubel_llvm`, from another chat)

- It emits textual LLVM IR, assembled by clang 15 or newer, with a runtime written in C. The
  collector is single-threaded and stop-the-world with a conservative stack scan, and the
  roadmap lists concurrency last.

**Measured cost of a thread-safe `Value`** (scratch copy outside the repository, discarded)

A mechanical swap of `Rc` for `Arc` and `RefCell` for `RwLock` in the interpreter and builtins
compiled with no errors. Release builds, one thread:

| Workload | `Rc` + `RefCell` (live) | `Arc` + `RwLock` |
|---|---|---|
| Mixed: list push and index, struct field write, calls, closure calls | 1.156 s | 1.152 s |
| Worst case for reference counting: a closure that captured 40 lists, called 150 000 times | 0.457 s | 0.511 s (+12%) |

All 369 fixtures in `tests/fixtures` gave identical output and exit status, with no hangs. This
measures uncontended cost in an interpreter whose own overhead hides it. It says nothing about
contention between threads or about native code, where a lock or atomic on every list access
would matter far more.

---

## 2. The model

### 2.1 Tasks

- `async fn` declares an asynchronous function. Calling it builds a `Task<T>` and does nothing
  else (A9). A task is a compiler-generated state machine that holds only the variables alive
  across a wait (A8). An async function is written `async fn f() Task<T>` and its body returns
  `T`; with no result it is written bare, `async fn run()`, and means `Task<void>`. `async { ... }`
  is a cold task over a block that captures its scope as a closure does.
- `await task` runs the task to completion from the awaiting task and yields its result. Awaiting
  a cold task inline allocates nothing; the machine runs inside the awaiting task's frame.
- `await` is legal only directly inside an async function or an async block. `main` may be async;
  the interpreter runs it to completion, because nothing else can start async code before
  `Task.spawn` exists (AS3).
- `Task.spawn(task)` starts a task on the pool and returns a handle that can be awaited, or
  joined from synchronous code.
- A task frame is allocated once by the runtime and does not move after it first runs. A borrow
  of a task's own local that is live across `await` is therefore valid, and no `Pin`-like
  construct is needed. (Analysis, to be checked against `borrow_check.rs` when built.)
- Frame storage per tier: HIGH keeps the frame on the GC heap, LOW in an owned block, and a
  detached MID task in a private arena owned by the task (A10). A scoped MID task allocates from
  the enclosing arena, which therefore needs thread-safe allocation.

### 2.2 What each tier gets

| | HIGH | MID | LOW |
|---|---|---|---|
| Scoped parallel work (borrows the enclosing scope) | yes | yes | yes |
| Detached tasks | yes | yes | yes |
| `async fn` and `await` | yes | yes | yes |
| Task frame | GC heap | private arena (detached), enclosing arena (scoped) | owned block |
| May a detached task capture | sendable values only | sendable values only | sendable values only |

### 2.3 The sendable rule (A7)

Only sendable values cross into a task. Arena references and borrows are never sendable into a
detached task. A borrow of the enclosing scope is allowed into a scoped task when the borrowed
type is `Sync`.

| Value | Crosses by |
|---|---|
| `int`, `bool`, `double`, `char`, immutable `string`, the prelude's `Ordering` | copy |
| A struct or an enum with an `impl Send`; a tuple, array, optional, `List`, `Dictionary`, `Queue`, `Stack`, `Set`, `InlineList` of sendable parts (HIGH) | deep copy at the boundary |
| `Unique<T>` with sendable `T` | move |
| `SyncShared<T>`, `Mutex<T>`, `RwLock<T>`, `Atomic<T>`, `Channel<T>`, `Semaphore`, `Barrier`, `Condvar` | shared handle |
| `Shared<T>` (not thread-safe), `GcRef` into another task's heap, `ArenaRef`, a borrow into a detached task | not sendable: compile error |
| A lock guard | not sendable, and may not be live across `await` (A15) |

AS4a (2026-11-24) built the rule as two marker traits, `Send` and `Sync`; "AS4 decisions" in
section 0 says what has each. AS4b (2026-11-27) enforces it at `Task.spawn` (`TYPE-147`). The boundary at run time still
refuses a closure, a `Shared`, a task or a pool, naming its kind, for what a trusted `unsafe impl
Send` lets through.

Copy at the boundary means a task never sees later mutations by its parent and the parent never
sees the task's. Results come back by the same rule. The copy is cycle-aware.

### 2.4 Scopes (A14, A19)

```ubel
using let s = Task.scope() {
    s.spawn(crunch(left))
    s.spawn(crunch(right))
}
```

This is a proposed form, not implemented. The scope is a blocking scope: when the block ends, the
parent waits for every task spawned in it and runs queued tasks while it waits, so the pool cannot
deadlock on itself. A task in a scope may borrow data of the enclosing function. A cancelled scope
waits for its children before it returns. A scope is never an awaitable value in v1.

### 2.5 Synchronization primitives (A11, A16, A19, A20, A21)

- `Mutex<T>`, `RwLock<T>`: owned lock containers. `lock`, `read` and `write` return a guard bound
  with `using`. A guard may not be live across `await` (A15). `try_lock`, `try_read`, `try_write` and the
  `*_timeout` forms give a guard that was not taken when the lock could not be had, and the `using` runs no
  body then (AS5e part 2). `AsyncMutex<T>` is the variant whose `lock` is awaited, with a guard that may stay
  held across an `await`.
- `SyncShared<T>`: shared ownership with a built-in lock (A16). Cloning the handle shares it. Built in AS4c:
  an `Arc` of a lock around plain data, reached by a field, an index, a method, `SyncShared.load`,
  `SyncShared.store` and `SyncShared.update`.
- `Condvar`, `Semaphore`, `Barrier`: built in AS5d. A `Condvar` waits with a `MutexGuard` (`wait(g)` in
  place, `notify_one`, `notify_all`), a `Semaphore` counts permits (`acquire`, `release`, `try_acquire`,
  `available`) and a `Barrier` is reusable and gives `true` to the last task of a round. `Barrier` together
  with a scope is the frame lock-step primitive (2.9). AS5e part 1 adds `acquire_timeout`, `wait_timeout` and
  `recv_timeout`, which take a `Duration`.
- `Atomic<T>` for integers and `bool`. Operations take an optional ordering (`Relaxed`,
  `Acquire`, `Release`, `AcqRel`, `SeqCst`) and default to `SeqCst` (A20). The interpreter makes
  every operation sequentially consistent, so a weaker ordering is only observable in native code,
  for example on ARM.
- `Channel<T>`: multi-producer multi-consumer, bounded (with backpressure) and unbounded (A21).
  `try_recv` is built (AS5c); timeouts need a time type and wait for AS5e. `select` is deferred.
- These are compiler built-ins in the same way as `SyncShared.new` today, and move into a
  `std.sync` namespace when the module system exists.

Every blocking operation (`lock`, `read`, `write`, `Condvar.wait`, `Semaphore.acquire`,
`Barrier.wait`, `Channel` send and receive on a full or empty channel, a scope's join) parks
through the executor, never through the operating system directly (see 2.8).

### 2.6 Failure and cancellation (A17)

- A panic inside a task is captured. Awaiting or joining the task returns it as an error. The
  exact typing is an open detail (section 5, item 2).
- A detached task whose handle is dropped without being awaited reports a panic to the error
  output and the engine's hook, and the program continues.
- Cancellation is cooperative. A cancelled task stops at its next `await`. A long loop with no
  `await` checks `Task.cancelled()` itself.
- In a scope, a failing task cancels the scope's other tasks. The scope waits for all of them.

### 2.7 Traits (A18)

`async fn` can be a trait method, with its tier written as for any method and an impl matching it
exactly (S4). The returned task is a state machine of unknown size, so a call through `dyn`
boxes it: the vtable entry returns a pointer to a boxed task. Static calls never box. S6's
object-safety rule is amended so that an async method does not make a trait un-`dyn`-able; the
other S6 conditions are unchanged. The box comes from the GC in HIGH, from the caller's arena in
MID and from the default heap allocator in LOW, freed when the task completes. A note is printed
at such a call site in LOW code so the allocation is not silent.

As built (AS7), the signature is written like a function's, `async fn run(self) Task<int>`, with a body (a
default) or without one. An impl repeats `async`, and a mismatch in either direction is `TYPE-125`. A call
through a bound, through a `dyn`, by the qualified form or on a type builds a cold task, and the task may be
spawned when the receiver, the arguments and the result are `Send`: a type parameter through a `Send` bound,
a `dyn` through `Send` among the traits of its trait (`trait Job: Send`). The interpreter boxes nothing and
the note at the call site belongs to the native backend, which has no note severity to print it with yet.

### 2.8 The executor and the engine (A12, A13)

- The runtime supplies a work-stealing thread pool. The engine can replace it through an executor
  interface. The interface carries at least: start a task, wake a task, run queued work while
  waiting, and park and unpark the calling worker or fiber.
- Because the engine can replace the pool, the blocking primitives in 2.5 call the park hook. A
  fiber-based job system (as in the Naughty Dog engine) parks a waiting fiber and runs other work
  instead of blocking a thread; a direct operating system lock would stall its workers.
- `spawn` either runs the task in parallel or reports an error (A13). Where there are no threads
  (the wasm playground), `spawn` reports the error. Awaiting a cold task inline needs no thread and
  works everywhere.
- Built in AS3b (2026-11-21): the interface is the `Executor` trait (`interpreter/executor.rs`), and
  the host lends threads or fibers to the pool instead of receiving one job per task. The runtime
  keeps the queue and the worker interpreters; the host runs the worker loops and the program's
  `main`, parks a caller that has to wait and wakes it when the pool changes state. The default
  executor gives each worker an operating-system thread. The default worker count (the logical
  cores minus one, at least one) is replaced by `--workers`, `UBEL_WORKERS`,
  `Interpreter::set_worker_count` or `Executor::preferred_workers`. Thread names and affinity are
  not part of the interface: an engine that pins threads starts the threads itself.

### 2.9 Frame lock-step

A game frame is a scope. Work that must finish before the frame ends is spawned in the scope; the
scope's end is the lock-step point. `Barrier` covers phases inside a frame. A frame arena (MID)
can be shared by the scope's tasks, because the scope outlives them and the arena allocates
thread-safely. Automatic scheduling from declared read and write sets (`@system` in an ECS) is
not part of this design; it belongs to ECS code generation.

### 2.10 Memory model

Happens-before edges: a lock release before the next acquire of the same lock; an atomic store
before a load that reads it, according to the ordering; a channel send before the matching
receive; a task's spawn before its first step; a task's last step before the `await` or join that
reads its result; a scope's tasks before the scope's end. A program that type-checks and does not
use `unsafe` has no data race on language-level values.

---

## 3. What the choices made against the recommendation cost

**A3, real threads in the interpreter.** The `Rc`/`Arc` swap itself is cheap (section 1). The
work is elsewhere:

- `Interpreter` has to split into shared state (the method, enum and struct tables, the AST, an
  append-only function table behind a lock, `statics` behind a lock) and per-task state (`env`,
  the call stack, `pool_capacity_stack`).
- The thread-local output capture has to be carried into worker threads.
- Each worker needs a stack large enough for a tree-walking recursion. The entry points already
  run on a 256 MB thread; tasks need a smaller, configurable size.
- The wasm playground cannot run threaded programs (A13).
- Which values are thread-safe is an implementation choice that the language does not fix
  (section 5, item 1).

**A6, async in every tier.**

- A state-machine transform for every tier, with frame storage chosen per tier.
- The borrow checker treats `await` as a point where the task can move to another thread, and a
  new pass enforces the sendable rule.
- `TIER-002`, `TIER-003` and the parse error for `async fn` in MID or LOW are retired (done in AS2),
  and the `await` column of the tier table in `tier-model.md`, the Async guide, `MEMORY_MODEL.md`
  section 8 and `PARSER_RULES.md` section 11 say so.
- `async` becomes part of a method signature in traits (2.7).
- The interpreter pays almost nothing extra, because it does not enforce tiers at run time. The
  cost lands in sema and in the native backend.

**A11, the full set of primitives.** More to build, test and document than a small core. Locks
can deadlock, and the language does not prevent it. The blocking primitives need the executor's
park hook, so they are built after it. A deadlock-free layer in the style of Verona's
behaviour-oriented concurrency stays parked (section 6).

**A18, automatic boxing.** One allocation for each async call made through `dyn`. In LOW that
allocation is hidden, hence the note at the call site. Static dispatch is unaffected. The interpreter
allocates nothing extra and the note is not built (AS7 decisions).

**AS1, `using` accepts any type.** The recommendation was an error for a binding whose type has no
`Dispose` impl. As built, such a block compiles and does nothing at its end. A forgotten
`impl Dispose`, a misspelled method, or an inherent method named `dispose` that is not the
`Dispose` impl therefore gives no error and no cleanup. That is the accept-and-ignore trap that AS1
set out to close, and it stays open for user types. The guard types of AS5 implement `Dispose`
themselves, so a lock guard is not exposed to it. If the trap shows up in practice, a warning for a
`using` binding whose type has a method named `dispose` but no `Dispose` impl is cheap to add.

**AS4, `Send` and `Sync` are explicit opt-in impls.** The recommendation was marker traits derived
structurally from the fields. As decided, a struct or enum that crosses into a task needs an
`impl Send` of its own, and forgetting it is a compile error, so the table of section 2.3 (which says
"of sendable parts") is rewritten at AS4. The built-in types (`List`, `Dictionary`, tuples, arrays,
closures) still need compiler rules that depend on their parts, because conditional impls on built-in
types are not built (`TYPE-129`). Decided 2026-11-24: an `impl Send` is checked against the fields
(`TYPE-145`), and an `unsafe impl Send` is trusted. The checked impl adds only the opt-in. The
trusted one lets a struct that holds a `Shared<T>` be declared sendable, which is a data race the
compiler cannot see; it can be found by searching for `unsafe impl`. A generic library can still write
`T: Send` as a bound.

**AS4c, `SyncShared.update(w, f)`.** The recommendation was fields, methods, `load` and `store`,
because a method of `T` called through the handle already is a locked step with several statements.
As decided, a closure form exists too. The closure runs on the calling thread while the cell is
locked, so it can do anything a closure does, including waiting for another task, and the lock stays
held for all of it. The one mistake the compiler cannot see, reaching the same handle from inside,
is a run-time panic. A long closure makes every other task that needs the cell wait, which is the
reason to keep it short and the reason a lock type with a guard (AS5) can be better for long work.

---

## 4. What was checked against outside work

The design was compared with published designs before it was written down. The result: no
decision was reversed, five points were tightened, and one earlier statement was corrected.

- **A claim corrected.** During the session it was said that sending a value so that the sender
  loses it ("move") could not be made sound for HIGH without a large change. Swift's region-based
  isolation (SE-0414, SE-0430) does exactly that, with a flow-sensitive analysis. It is a large
  change, so copy at the boundary stays the v1 rule, and move is a realistic later upgrade
  (section 6).
- **A14 (blocking scopes).** Rust's async cannot offer parallelism together with borrowing from
  the parent, because a future can be forgotten or dropped, while a thread scope blocks on exit.
  Ubel has no safe way to leak a task, but cancelling a suspended parent is the same hole, so the
  scope blocks and a cancelled scope waits for its children.
- **A11 and A12 (park through the executor).** Zig 0.16 moved its mutex and condition types onto
  its `Io` interface, an interface passed like an allocator, so one program can run on threads or
  fibers. The Naughty Dog engine parks a fiber instead of blocking a thread.
- **A15 (guards across `await`).** Rust's rule, applied here, because a task can resume on another
  thread.
- **A13 (`spawn` guarantee).** Zig separates a call that may run serially from one that must run
  concurrently. The requirement in A4 is the second.
- **A7 (risk).** Kotlin/Native required freezing an object graph before sharing it between
  threads, and replaced that model in 1.7.20 with free sharing. The Ubel rule is compile-time and
  copies automatically instead of failing, which is closer to Swift's route. Error messages must
  be clear and the later upgrades matter for HIGH's easy-tier promise.
- **A8 (the field is split).** Go, Java's virtual threads and Zig 0.16 use separate stacks (Zig
  removed its stackless `async` and later returned with a colorless design). Rust, C#, Kotlin and
  Swift use state machines. The cost of A8 is that `async` shows in signatures and spreads
  through callers.
- **State-machine size.** Rust's project goals for 2026 list async future bloat: nested futures
  grow quickly, and locals that live across several awaits keep their slots for the whole life of
  the future. The plan therefore includes a size report and a rule that a recursive async function
  boxes its recursive call.
- **LLVM coroutines.** The frontend supplies the frame's allocation, so a frame can live in the
  GC heap, a task arena or an owned block per tier. The LLVM documentation states that
  compatibility across releases is not guaranteed, so the clang version is pinned.

Sources: `without.boats/blog/the-scoped-task-trilemma`;
`internals.rust-lang.org/t/blog-post-a-formulation-for-scoped-tasks/18448`;
`github.com/apple/swift-evolution/blob/main/proposals/0414-region-based-isolation.md`;
`github.com/swiftlang/swift-evolution/blob/main/proposals/0430-transferring-parameters-and-results.md`;
`arxiv.org/pdf/2309.02983` (reference capabilities for flexible memory management, the Verona
region model); `microsoft.github.io/bocpy`;
`blog.jetbrains.com/kotlin/2020/07/kotlin-native-memory-management-roadmap/`;
`blog.bokvi.com/blog/zig-in-2026/`;
`gdcvault.com/play/1022187/Parallelizing-the-Naughty-Dog-Engin`;
`goals.rust-lang.org/2026/async-future-memory-optimisation.html`;
`releases.llvm.org/11.0.1/docs/Coroutines.html`.

---

## 5. Open details, with a recommended default

None of these has been confirmed. Each is settled before the slice that needs it, as options with
a recommendation.

1. **Interpreter strategy for threads.** (a) Make every `Value` thread-safe with `Arc` and
   `RwLock` (measured in section 1). (b) Keep `Rc` inside each task and give shared payloads
   (`SyncShared`, `Mutex`, `Channel`, `Atomic`) a thread-safe backing, with a deep copy at the
   boundary. Recommended: (b). It models the native design (per-task heaps, copies at the
   boundary) and makes a program that relied on accidental sharing fail in the interpreter
   instead of racing in native code. (a) stays the fallback because it is mechanical and cheap.
   *Decided 2026-11-19:* (b), as recommended. Built in AS3a.
2. **Signature and typing of async functions and failed tasks.** *Signature decided 2026-11-17:*
   `async fn f() Task<T>` with a body that returns `T`, and a bare `async fn run()` for no result,
   which means `Task<void>` (against the recommendation of an explicit `Task<void>`). *Failure
   typing decided 2026-12-16:* `Task<User!>`, with `await` re-raising a captured panic and `t.capture()`
   handing it back as a failure (the earlier tour wrote `Task<User>!`, which means the call itself can
   fail). Built in AS6. AS2 already accepts `Task<User!>` as a declared result and rejects
   `Task<User>!` (`TYPE-144`).
3. **Executor interface shape.** The methods in 2.8, the default worker count (recommended:
   logical cores minus one, at least one), thread names and affinity for engines that pin
   threads. *Decided 2026-11-19:* logical cores minus one, at least one, and no pin or affinity
   settings on the default pool. An engine that pins threads brings its own executor.
   *Decided 2026-11-21 and built in AS3b:* the host lends threads or fibers to the pool, the count
   is set by `--workers`, `UBEL_WORKERS` and the API, and a waiting worker blocks, runs its own
   awaited task when that is still queued and runs no other queued task, all as recommended. See
   "AS3b decisions" in section 0.
4. **Awaiting a task more than once.** *Decided 2026-11-17:* a task is awaited at most once. A second
   await is a run-time error in every tier. The compile-time error where the move checker can see
   it is not built: the move checker tracks only LOW-tier `Unique` locals, so it needs a pass over
   task values first.
5. **Cleanup trait name.** *Decided 2026-11-17:* `Dispose`, matching `using`. Built in AS1 as a `@tier(low)` prelude trait with
   `fn dispose(self) void`.
6. **Marker traits.** Whether `Send` and `Sync` are written in bounds of generic library code.
   Recommended: compiler-known marker traits, derived structurally, writable as bounds.
   *Decided 2026-11-19, against the recommendation:* `Send` and `Sync` are explicit opt-in impls, so
   nothing is sendable until a type says so. Built in AS4. Cost: section 3. Still open for AS4:
   whether the compiler checks an impl against the fields or trusts it.
7. **Names.** `Task.spawn`, `Task.scope`, `Task.cancelled`, the async-aware lock type, the
   ordering names. `Task.spawn` needs the parser to accept `Task` followed by `.` in expression
   position. *`Task.spawn` and `join` decided 2026-11-19 and built in AS3a:* `Task.spawn(t)` returns
   the same `Task<T>`, running, `join()` waits for it, and the parser accepts `Task` before a `.`.
   `Task.scope`, `Task.cancelled`, the lock type and the ordering names stay open.
8. **Diagnostics.** Codes for: a value that is not sendable, a lock guard live across `await`,
   an awaited-twice task, `spawn` where threads do not exist, a captured panic that was never
   awaited. Allocated in `DIAGNOSTICS_RULES.md` at the slice that introduces each.
9. **Native work.** A thread-aware collector (thread registry, stop-the-world across threads,
   per-thread allocation) is a prerequisite for parallel HIGH code in native builds; parallel MID
   and LOW code does not depend on it. Coroutine lowering and the pinned LLVM version belong to
   the backend's own roadmap. Neither is touched by this document.

---

## 6. Parked

- **Awaitable borrowing scopes.** Would need tasks that cannot be dropped while their children
  run.
- **Move into a task without a copy,** by region analysis as in Swift, and **sending a whole arena
  to a task in one step,** as Verona does with regions.
- **A deadlock-free layer** in the style of behaviour-oriented concurrency (Verona), over the lock
  types.
- **`select`** over several channels.
- **Automatic parallel scheduling** from declared read and write sets.

---

## 7. Delivery order

Design first, then slices, each with fixtures, mutation checks and a fresh-clone verification, as
for traits.

| Slice | Content | Depends on |
|---|---|---|
| **AS0** | This document and the public status page. | none |
| **AS1** | **Done 2026-11-18.** `using` cleanup: the `Dispose` trait, run on every exit path (`return`, `break`, `continue`, `?`, failure, panic), reverse order for several bindings. The cleanup runs for a bound value whose type implements `Dispose`, and a binding of any other type is accepted and has none (**against the recommendation**, which was a type check). Cancellation arrives with AS6. Useful on its own. | AS0 |
| **AS2** | **Done 2026-11-17.** Async core in sema and the interpreter: `async fn` typing, cold `Task<T>`, `await` that runs a task inline, tier rules opened. No threads yet. | AS0 |
| **AS3a** | **Done 2026-11-19.** Threads in the interpreter: a worker interpreter on each thread, the copy at the task boundary (moved here from AS4), the pool, `Task.spawn`, `join`. | AS2 |
| **AS3b** | **Done 2026-11-21.** The executor interface (`Executor` and `Lend`: the host lends threads or fibers, and every wait and wake of the pool goes through it), a pool that runs on it, the park hook and the worker-count setting (`--workers`, `UBEL_WORKERS`, the API). | AS3a |
| **AS4a** | **Done 2026-11-24.** `Send` and `Sync` as prelude marker traits, `unsafe impl`, impls checked against the fields (`TYPE-145`, `TYPE-146`), the rules for built-in types. | AS3 |
| **AS4b** | **Done 2026-11-27.** The `Task.spawn` check (`TYPE-147`): a task is sendable by where it was built, and a function of the program has a type of its own that is `Send`. | AS4a |
| **AS4c** | **Done 2026-11-29.** A real `SyncShared`: an `Arc` of a lock around plain data, a lock for each access, `TIER-014` lifted for it, `TYPE-148` for what cannot go in, and field access through `Unique`, `Shared` and `SyncShared`. | AS4a |
| **AS5** | Delivered in slices. **AS5a, done 2026-11-30:** parking through the executor and `Atomic` with `MemoryOrder`. **AS5b, done 2026-12-03:** `Mutex`, `RwLock`, the guards and the guard rules. **AS5c, done 2026-12-08:** `Channel` with `bounded`, `close` and `T?` from `recv`. **AS5d, done 2026-12-09:** `Condvar`, `Semaphore`, `Barrier`. **AS5e part 1, done 2026-12-10:** `Duration`, `Instant`, `acquire_timeout`, `wait_timeout`, `recv_timeout`. **AS5e part 2, done 2026-12-14:** `try_lock`, the lock timeouts and `AsyncMutex`. **AS5f, done 2026-12-15:** a replacement worker when a task on a worker has to wait. Next: AS7, async in traits. | AS1, AS3, AS4 |
| **AS6** | **Done 2026-12-18.** `Task.scope()` with `s.spawn`, borrows of `Sync` data into the tasks of a scope with a lexical check (`TYPE-157`), `t.cancel()`, `s.cancel()` and `Task.cancelled()` with cancellation in every wait, `t.capture()` and the report of a task that nobody awaited. `TYPE-156`, `TYPE-157`. | AS1, AS3, AS5 |
| **AS7** | **Done 2026-12-22.** `async` methods in traits, in default methods and in trait impls (`PARSE-004` lifted for them), `TYPE-125` for an impl that does not repeat the word, and calls through a bound, through a `dyn`, by the qualified form and on a built-in type read as async calls by the `Task.spawn` check, with `TYPE-147` naming a `Send` bound or supertrait. The interpreter boxes nothing; the note at a LOW call site stays with the native backend. | AS2 |
| **AS8** | Native backend items: thread-aware collector, coroutine lowering. Planned in the backend's own documents. | AS2 and the backend |
