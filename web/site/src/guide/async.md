# Async

> **Status: the async core runs.** A call to an `async fn` builds a task that has not started,
> `await` runs it where it is awaited, and `async { ... }` makes a task from a block. All of it
> works in every tier. A task that is only awaited runs inline where it is awaited, and
> `Task.spawn` runs one on a pool of worker threads (see below). Sharing data between tasks is the
> next stage of a larger design, summarised below.

## Async functions and `await`

An async function declares the task it returns, `Task<T>`, and its body returns a `T`. A call does
not run the body. It builds a task, and `await` runs the task and yields the `T`. A function with
no result is written without a return type and means `Task<void>`:

<!-- ubel-test: run -->
```ubel
async fn double(x: int) Task<int> {
    println("running")
    return x * 2
}

async fn greet() {
    println("hello")
}

async fn main() {
    let t = double(21)
    println("built, not run")
    let n = await t
    println(n)
    await greet()
}
```

```text
built, not run
running
42
hello
```

`main` may be async. It is run to completion, since nothing else could start async code yet.

## Blocks

`async { ... }` is a task over a block. It captures what it uses from the scope around it as a
closure does, `return` ends the block, and it runs nothing until it is awaited:

<!-- ubel-test: run -->
```ubel
async fn main() {
    let offset = 2
    let t = async {
        println("in the block")
        return 40 + offset
    }
    println("block built")
    println(await t)
}
```

```text
block built
in the block
42
```

## Rules

`await` is legal only directly inside an async function or an async block, in any tier. Anywhere
else, including inside a plain lambda in an async function, it is
[TYPE-143](../errors/type.md#type-143):

<!-- ubel-test: error TYPE-143 -->
```ubel
async fn one() Task<int> {
    return 1
}

fn plain() int {
    return await one()
}

fn main() {
}
```

The declared result must be a task. `async fn count() int` is
[TYPE-144](../errors/type.md#type-144):

<!-- ubel-test: error TYPE-144 -->
```ubel
async fn count() int {
    return 1
}

fn main() {
}
```

`await` needs a `Task<T>`. Awaiting an ordinary value is
[TYPE-106](../errors/type.md#type-106):

<!-- ubel-test: error TYPE-106 -->
```ubel
async fn run() {
    let n = 5
    let m = await n
}

fn main() {
}
```

Other rules:

- A task is awaited at most once. A second `await` of the same task stops the program with an
  error. There is no compile-time check for it yet.
- Async methods work in an `impl` block, in a trait and in an impl of a trait (see [Async methods in
  traits](#async-methods-in-traits)).
- `async`, `await` and `Task` are reserved words
  ([Keywords](../reference/keywords-and-operators.md)).
- The native backend does not build async code yet.

## Running tasks on other threads

`Task.spawn(task)` hands a task to a pool of worker threads and gives the same task back, now
running. Wait for it with `await` in async code, or with `.join()` anywhere. Both give the result
of the task, and a task is awaited or joined once.

<!-- ubel-test: run -->
```ubel
async fn double(n: int) Task<int> {
    return n * 2
}

fn main() void {
    let a = Task.spawn(double(1))
    let b = Task.spawn(double(2))
    println(a.join() + b.join())
}
```

```text
6
```

A program that never writes `Task.spawn` starts no threads, and `.join()` on a task that was never
spawned runs it right there. An `async { }` block can be spawned too, and it takes the names it
uses from the code around it.

What goes into a task is **copied**. A change made inside a task is not seen by the code that
spawned it, what was shared inside the copy stays shared, and the result comes back as a copy. A
value that cannot be copied is refused, when the program runs, with an error that names it: a
`Shared`, a task, a `Pool` or a closure. A `SyncShared` is the exception: it is sent as the cell it is, not copied (see [Sharing with SyncShared](#sharing-with-syncshared)). A function declared in the program can be
sent. A task sees the constants and statics as they were when the pool started, and it cannot
write a static.

A panic in a task reaches the one that awaits it, with its message, and a `fail` arrives as a
failure. The pool has one worker fewer than the machine has logical cores, and at least one, and it starts extra ones for tasks that wait (see [Tasks that wait](#tasks-that-wait)). `ubel run
--workers N` or the `UBEL_WORKERS` environment variable sets another number, and a program that
embeds the interpreter calls `set_worker_count`. There are no threads in the browser playground, so
`Task.spawn` reports an error there.

### Who runs the workers

The pool does not start threads itself. It hands the worker loops, and the program's own `main`, to
an `Executor`, which decides where they run. The default executor gives every worker an operating
system thread. An engine that owns its threads, to pin them to cores or to run the workers as fibers
of its job system, brings an executor of its own and gives it to the interpreter with
`set_executor`. Every wait of the pool goes through the executor (`park_until`), and so does every
change a waiter could be waiting for (`wake`), so a fiber host can park a fiber where a thread host
would block a thread. An executor may also say how many workers it wants (`preferred_workers`), and start an extra one when a task on a worker waits (`start_extra_worker`); an
explicit `--workers` or `UBEL_WORKERS` count wins over that. A thread or fiber that runs a worker
needs at least 128 MiB of stack, which the runtime cannot check.

### Send and Sync

A value can go into a task only when its type is `Send`, and a task can use a shared view of a value
only when its type is `Sync`. Both are traits with no methods. A struct or an enum has one only when
it says so with an `impl`, and nothing is worked out from its fields, so forgetting the impl is an
error wherever `Send` is asked for and not a quiet default. The impl is checked against the fields:

<!-- ubel-test: run -->
```ubel
struct Job { id: int, name: string }

impl Send for Job {
}

fn main() {
    let job = Job { id = 1, name = "index" }
    println(job.name)
}
```

`impl Send for Job` is accepted because every field of `Job` is `Send`. A field that is not, such as
a `Shared<int>`, makes the impl an error (`TYPE-145`) that names the field:

<!-- ubel-test: error TYPE-145 -->
```ubel
struct Holder { cell: Shared<int> }

impl Send for Holder {
}

fn main() {
}
```

A type that is safe to send in spite of what the compiler can see takes `unsafe impl Send for Holder
{}`. That impl is trusted and not checked, so it is the one place a data race can be introduced, and
`unsafe` makes it easy to find. `unsafe impl` is for `Send` and `Sync` only.

A built-in type needs no impl and cannot be given one. Numbers, `bool`, `char` and `string` have both
markers. A tuple, an optional, a `List`, a `Dictionary` and the other collections have a marker when
every part has it. `Unique<T>` has what `T` has, and `SyncShared<T>` has both when `T` is `Send`.
`Shared<T>`, references, borrowed views, function values and tasks have neither. A generic function
asks for a marker with a bound, `fn run<T: Send>(x: T)`, and a generic type makes its impl
conditional, `impl<T: Send> Send for Box<T> {}`.

### What Task.spawn asks for

`Task.spawn` takes only a task that is `Send`. When the task is spawned, the compiler asks it of
everything that goes into the task (the arguments of the async call, the receiver of an async
method, the names an `async { }` block uses from outside it) and of the result the task gives back:

<!-- ubel-test: run -->
```ubel
struct Job { id: int }

impl Send for Job {
}

async fn describe(j: Job) Task<int> {
    return j.id
}

fn main() {
    let job = Job { id = 7 }
    let t = describe(job)
    Task.spawn(t)
    println(t.join())
}
```

A value that is not `Send` is an error that names it (`TYPE-147`):

<!-- ubel-test: error TYPE-147 -->
```ubel
async fn take(s: Shared<int>) Task<int> {
    return 1
}

fn go(s: Shared<int>) {
    Task.spawn(take(s))
}

fn main() {
}
```

A task that is only awaited takes nothing across, so the same call without `Task.spawn` is fine.
Where a task came from is followed through a `let`, a short declaration, a block, and the branches
of an `if` or a `match`. A task that came through a parameter, a mutable variable, the return value
of a function or a collection is not known to be `Send`, and is refused with that reason. A function
of the program is `Send`, so `Task.spawn(apply(double, 21))` works; a closure is not, and neither is a
function held in a parameter, a mutable variable or a collection. The run-time check of what crosses
is still there for what a trusted `unsafe impl Send` lets through.

### Sharing with SyncShared

A `SyncShared<T>` is the one value that is shared between tasks on purpose. It holds a `T` behind a
lock, a copy of the handle is the same cell, and it can be made in every tier. What goes in has to be
`Send`, because the cell keeps plain data ([TYPE-148](../errors/type.md#type-148)).

Every way into the contents takes the lock, works on a private copy and puts it back, so a read is
always a copy:

- `w.n`, `w.n = v`, `w[i]` and `w.n += 1` read and write a field or an element. `w.n += 1` is one
  locked step. `w.n = w.n + 1` is two, and can lose an update.
- `w.method(args)` runs a method of the contents under one lock, so a whole method is one step. A
  path such as `w.items.push(4)` or `w.inner.n = 5` runs under one lock too. What a method changed is
  kept when it returns, and dropped when it panics.
- `SyncShared.load(w)` copies the contents out, `SyncShared.store(w, v)` replaces them, and
  `SyncShared.update(w, f)` gives `f` a copy, keeps what `f` returns and returns it.

<!-- ubel-test: run -->
```ubel
struct Counter {
    n: int,
}

impl Send for Counter {
}

async fn add_each(w: SyncShared<Counter>, k: int) Task<int> {
    for i in 0 .. k {
        w.n += 1
    }
    return k
}

fn main() void {
    let w = SyncShared.new(Counter { n = 0 })
    let a = Task.spawn(add_each(w, 500))
    let b = Task.spawn(add_each(w, 500))
    a.join()
    b.join()
    println(w.n)
}
```

```text
1000
```

Code that runs under the lock must not reach the same handle again. A method, an `update` closure or
an operator that does is stopped with a panic that says so, where waiting would never end:

<!-- ubel-test: ok -->
```ubel
fn main() void {
    let w = SyncShared.new(1)
    SyncShared.update(w, fn(x) SyncShared.load(w) + 1)
}
```

```text
✗ runtime error: panic: this `SyncShared` is already locked by this task: code that runs under its lock (a method, an `update` closure, an operator) reached the same handle again
```

A task that waits for a lock waits through the executor of the run, which parks it and wakes it when the
lock is let go, and the cost of an access grows with the size of what the cell holds. Two handles locked in opposite order by two tasks can still
wait for each other.

### Atomic counters and flags

An `Atomic<T>` is an integer of any width, or a `bool`, that tasks read and change without a lock of
their own. A copy of the handle is the same atomic, so it can be given to every task, held by a struct
or kept in a static. It is made with `Atomic.new(v)` in every tier, and anything that is not an integer
or a `bool` is refused ([TYPE-149](../errors/type.md#type-149)).

Its methods are on the handle, and the ones that change it give back the value from before:

| Method | Does |
|---|---|
| `a.load()` | gives the value |
| `a.store(v)` | puts `v` in |
| `a.swap(v)` | puts `v` in, gives the value before |
| `a.compare_exchange(expected, new)` | puts `new` in when the value is `expected`, and gives `true` when it did |
| `a.fetch_add(v)`, `fetch_sub`, `fetch_min`, `fetch_max` | change it as the name says (integers) |
| `a.fetch_and(v)`, `fetch_or`, `fetch_xor` | change it bit by bit (integers and `bool`) |

A narrow width wraps where the plain integer does: a `u8` at 256, an `i8` at 128.

Each method takes a `MemoryOrder` after its arguments if one is wanted: `Relaxed`, `Acquire`, `Release`,
`AcqRel` or `SeqCst`. Leaving it out is `SeqCst`. The interpreter runs every ordering as `SeqCst`, which
satisfies all of them, and checks that the one given suits the operation: a load has no `Release` or
`AcqRel`, a store no `Acquire` or `AcqRel` ([TYPE-150](../errors/type.md#type-150)).

<!-- ubel-test: run -->
```ubel
async fn count(a: Atomic<int>, k: int) Task<int> {
    for i in 0 .. k {
        a.fetch_add(1)
    }
    return k
}

fn main() void {
    let a = Atomic.new(0)
    let t1 = Task.spawn(count(a, 1000))
    let t2 = Task.spawn(count(a, 1000))
    t1.join()
    t2.join()
    println(a.load())
}
```

```text
2000
```

<!-- ubel-test: ok -->
```ubel
fn main() void {
    let ready = Atomic.new(false)
    ready.store(true, MemoryOrder.Release)
    if ready.load(MemoryOrder.Acquire) {
        println("ready")
    }
    let slot = Atomic.new(0)
    let won = slot.compare_exchange(0, 1)
    println(won)
}
```

### Locks and guards

A `Mutex<T>` holds a `T` that one task at a time can use, and a `RwLock<T>` lets many tasks read or one
task write. Both are made with `Mutex.new(v)` and `RwLock.new(v)` in every tier, and a copy of the handle
is the same lock, so it can be given to every task, held by a struct or kept in a static. What goes in has
to be `Send` ([TYPE-151](../errors/type.md#type-151)).

`m.lock()`, `rw.read()` and `rw.write()` take the lock and give a **guard**. The guard holds the lock until
the `using` block that binds it ends, so it has to be bound that way ([TYPE-152](../errors/type.md#type-152)):

<!-- ubel-test: run -->
```ubel
struct Counter {
    n: int,
}

impl Send for Counter {
}

async fn work(m: Mutex<Counter>, k: int) Task<int> {
    for i in 0 .. k {
        using let g = m.lock() {
            g.n += 1
        }
    }
    return k
}

fn main() void {
    let m = Mutex.new(Counter { n = 0 })
    let a = Task.spawn(work(m, 500))
    let b = Task.spawn(work(m, 500))
    a.join()
    b.join()
    using let g = m.lock() {
        println(g.n)
    }
}
```

```text
1000
```

A guard holds a private copy of what the lock holds, and the program works on the copy: a field, an index
and a method of `T` look through the guard, `*g` is the whole value, and `*g = v` and `*g += 1` change it.
When the block ends, a `Mutex` guard or a `RwLock` write guard puts the copy back and lets the lock go. A
panic that unwinds through the block throws the copy away instead, and there is no poisoning. A read guard
never writes ([TYPE-153](../errors/type.md#type-153)).

<!-- ubel-test: ok -->
```ubel
fn peek(r: RwLockReadGuard<int>) int {
    return *r
}

fn main() void {
    let total = Mutex.new(5)
    using let g = total.lock() {
        *g += 1;
        *g = *g * 2
        println(*g)
    }
    let rw = RwLock.new(7)
    using let r = rw.read() {
        println(peek(r))
    }
    using let w = rw.write() {
        *w = 8
    }
}
```

A statement that starts with `*g` continues the line before it, because statements need no terminator, so
that line ends with `;`.

A guard belongs to the thread that took the lock: it cannot be given to a task ([TYPE-147](../errors/type.md#type-147)),
and it may not be live across an `await` ([TYPE-154](../errors/type.md#type-154)). A task that asks for a lock it
already holds is stopped with a panic that says so, where waiting would never end. A `RwLock` lets a reader
in while no writer holds it and none waits, so a steady stream of readers cannot keep a writer out. Two
locks taken in opposite order by two tasks can still wait for each other.

### Channels

A `Channel<T>` is a queue that tasks put values into and take values out of. `Channel.new()` holds any
number of values, and `Channel.bounded(n)` holds at most `n`: a `send` on a full one waits until a receiver
makes room. The handle is shared, as a lock is, so a copy of it is the same channel and can be given to every
task. What is sent is copied and each receiver gets its own copy, so it has to be `Send`
([TYPE-155](../errors/type.md#type-155)).

<!-- ubel-test: run -->
```ubel
async fn produce(c: Channel<int>, k: int) Task<int> {
    for i in 0 .. k {
        c.send(i)
    }
    c.close()
    return k
}

fn main() {
    let c: Channel<int> = Channel.bounded(2)
    let p = Task.spawn(produce(c, 10))
    let mut sum = 0
    while true {
        let v = c.recv()
        if v == null {
            break
        }
        sum += v
    }
    p.join()
    println(sum)
}
```

`send(v)` gives `true` when the value was queued and `false` when the channel is closed. `recv()` gives the
oldest value, waiting while the channel is empty, and `null` once the channel is closed and empty, which is
how a loop knows to stop. `try_recv()` is `recv` that never waits. `close()` ends the channel: what was
queued before it can still be received, and a `send` after it queues nothing. A channel does not count its
senders, so somebody has to call `close()`, or a receiver waits for good. `len()` and `is_closed()` look at
the channel.

A task that waits on a channel holds its worker thread while it waits, as every wait does, and the pool
starts an extra worker when a task is queued behind it (see [Tasks that wait](#tasks-that-wait)), so tasks
that wait on one another need no worker each. There is no `select` yet.

### Condition variables, semaphores and barriers

A `Condvar` lets a task that holds a `Mutex` guard wait until another task says the data has changed.
`cv.wait(g)` puts the changes of the guard back, lets the mutex go, waits, takes the mutex again and
refreshes the guard, so `*g` shows what other tasks put in meanwhile. `cv.notify_one()` releases the oldest
waiter and `cv.notify_all()` releases every task that waits now. A notification with nobody waiting is lost,
and another task may take what a notification was about before the waiter has the mutex again, so the wait
goes in a loop that checks the condition.

<!-- ubel-test: run -->
```ubel
async fn publish(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        *g = 42
    }
    cv.notify_all()
    return 1
}

fn main() {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let t = Task.spawn(publish(m, cv))
    using let g = m.lock() {
        while *g == 0 {
            cv.wait(g)
        }
        println(*g)
    }
    t.join()
}
```

Only a `MutexGuard` can wait. A guard of a `RwLock` is a type mismatch ([TYPE-101](../errors/type.md#type-101)).

<!-- ubel-test: error TYPE-101 -->
```ubel
fn main() {
    let cv = Condvar.new()
    let rw = RwLock.new(1)
    using let w = rw.write() {
        cv.wait(w)
    }
}
```

A `Semaphore` counts permits. `Semaphore.new(n)` starts with `n`. `acquire()` takes one and waits while there
is none, `release()` gives one back, `try_acquire()` takes one when there is one and says whether it did, and
`available()` looks at the count. A `release` may take the count above `n`, and a permit is not tied to the
task that took it.

<!-- ubel-test: run -->
```ubel
async fn work(s: Semaphore, done: Atomic<int>) Task<int> {
    s.acquire()
    done.fetch_add(1)
    s.release()
    return 1
}

fn main() {
    let s = Semaphore.new(2)
    let done = Atomic.new(0)
    let a = Task.spawn(work(s, done))
    let b = Task.spawn(work(s, done))
    let c = Task.spawn(work(s, done))
    println(a.join() + b.join() + c.join())
    println(done.load())
}
```

A `Barrier` made with `Barrier.new(n)` holds each task at `wait()` until `n` tasks have called it, and then lets
them all go. `wait()` gives `true` to the last task to arrive in the round and `false` to the others, and the
barrier is ready for the next round at once, which is what a frame lock-step needs. A count below 1 is a
panic.

<!-- ubel-test: run -->
```ubel
async fn part(b: Barrier, total: Atomic<int>) Task<int> {
    total.fetch_add(1)
    b.wait()
    return total.load()
}

fn main() {
    let b = Barrier.new(2)
    let total = Atomic.new(0)
    let t = Task.spawn(part(b, total))
    total.fetch_add(1)
    b.wait()
    println(t.join())
}
```

Each of these waits holds the worker thread of the task that waits, as a wait on a channel does. The pool
starts an extra worker for the task queued behind it (see [Tasks that wait](#tasks-that-wait)), so three tasks
at a barrier of 3 finish on a pool of one. The main thread is a party that needs no worker, as in the example
above.

### Time and the timed waits

A `Duration` is a length of time and an `Instant` is a point on a clock that only goes forward. `Duration.secs(n)`,
`.millis(n)`, `.micros(n)` and `.nanos(n)` make a `Duration` from an `int` of at least 0, and `Duration.zero()`
makes none. `Instant.now()` reads the clock and `i.elapsed()` is the time since. Durations add, subtract, scale by
an `int` and compare, an `Instant` plus or minus a `Duration` is an `Instant`, and the difference of two
`Instant`s is a `Duration`. Both are plain values that are copied and sent to tasks like an `int`. A `Duration`
cannot be below zero: a subtraction that would go below is a panic, as is a negative count.

<!-- ubel-test: run -->
```ubel
fn main() {
    let a = Duration.millis(1500)
    let b = Duration.secs(2)
    println(a + b)
    println(b - a)
    println(a * 2)
    println(a < b)
    println(a.as_millis())
    let start = Instant.now()
    let later = start + Duration.secs(1)
    println(later - start)
    println(start.elapsed() < Duration.secs(60))
}
```

The timed waits take a `Duration`. `s.acquire_timeout(d)` gives `true` when a permit was taken and `false` when the
time ran out. `c.recv_timeout(d)` gives the value, or `null` when the time ran out or the channel is closed and
empty (`is_closed()` says which). `cv.wait_timeout(g, d)` gives `true` when it was notified and `false` when the
time ran out, and the guard shows the contents as they are then either way. A permit, a value or a notification
that is there is taken even when the time is 0, and a wait lasts at least as long as asked.

<!-- ubel-test: run -->
```ubel
fn main() {
    let s = Semaphore.new(0)
    println(s.acquire_timeout(Duration.millis(20)))
    let c: Channel<int> = Channel.new()
    println(c.recv_timeout(Duration.millis(20)))
    let m = Mutex.new(0)
    let cv = Condvar.new()
    using let g = m.lock() {
        println(cv.wait_timeout(g, Duration.millis(20)))
    }
}
```

A timeout is a `Duration` and not a number: `cv.wait_timeout(g, 5)` is a type mismatch
([TYPE-101](../errors/type.md#type-101)).

<!-- ubel-test: error TYPE-101 -->
```ubel
fn main() {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    using let g = m.lock() {
        cv.wait_timeout(g, 5)
    }
}
```

### Tasks that wait

A task that waits for a lock, a channel, a condition variable, a semaphore, a barrier or a task that is
still running holds its worker thread while it waits. The pool makes up for it, the way the
`block_in_place` of tokio does: when a task on a worker is about to wait and another task is queued, the
pool starts an extra worker, so that the number of workers able to run stays the number that was asked for
(`--workers`, `UBEL_WORKERS`). Three tasks at a barrier of 3 finish on a pool of one:

<!-- ubel-test: run -->
```ubel
async fn party(b: Barrier, id: int) Task<int> {
    let leader = b.wait()
    return id
}

fn main() {
    let b = Barrier.new(3)
    let a = Task.spawn(party(b, 1))
    let c = Task.spawn(party(b, 2))
    let d = Task.spawn(party(b, 3))
    println(a.join() + c.join() + d.join())
}
```

Nothing is started for a task that waits while nothing is queued behind it. The pool has at most 512 extra
workers, as the blocking pool of tokio does, and an extra worker that has nothing to do for 10 seconds ends.
Nothing detects a deadlock: a wait that no task will end holds its thread for good, and the tasks queued
behind it start more workers up to that limit. A program that gives the interpreter an executor of its own
gets extra workers only when that executor starts them (`start_extra_worker`).

## Taking a lock without waiting, or for a while

A `Mutex` has `try_lock()` and `lock_timeout(d)`, and a `RwLock` has `try_read()`, `try_write()`,
`read_timeout(d)` and `write_timeout(d)`. A `try_*` call never waits. A `*_timeout` call waits for at most the
`Duration`, and a lock that is free is taken even when the time is 0. Each is bound by `using` like `lock()`
and gives the same guard. When the lock could not be had, the `using` runs no body, so inside the body the
guard is always held. There is no else branch: code that has to run when the lock was busy goes after the
block.

<!-- ubel-test: run -->
```ubel
fn main() {
    let m = Mutex.new(1)
    using let held = m.lock() {
        // This task holds the lock, so try_lock gets nothing and the body does not run.
        using let g = m.try_lock() {
            println("never printed")
        }
    }
    using let g = m.try_lock() {
        *g = 5
        println("taken")
    }
    using let h = m.lock_timeout(Duration.millis(20)) {
        println(*h)
    }
}
```

A `using` can bind several guards. The first that gets nothing ends the statement, and the guards taken before it
are let go again. A `*_timeout` call on a lock that the same task already holds is the error that `lock()`
gives, and not a wait, because the wait could only end at the deadline. A timeout is a `Duration`, and a form
that another lock has (`try_read` on a `Mutex`) does not exist. Like `lock()`, each call has to be the
initializer of a `using` binding ([TYPE-152](../errors/type.md#type-152)).

<!-- ubel-test: error TYPE-152 -->
```ubel
fn main() {
    let m = Mutex.new(0)
    let g = m.try_lock()
}
```

## The lock of an AsyncMutex

An `AsyncMutex<T>` is a `Mutex` whose lock is awaited. `AsyncMutex.new(v)` makes one in every tier. `m.lock()` and
`m.lock_timeout(d)` give a task that takes the lock when it is awaited, `await m.lock()` gives an
`AsyncMutexGuard<T>`, and a `using` binds it like any other guard. It is the one guard that may stay held across
an `await`: the task keeps the lock while it waits for something else, and no other task gets in.
`m.try_lock()` is a plain call, and `await m.lock_timeout(d)` gives up when the time runs out.

<!-- ubel-test: run -->
```ubel
async fn pause() Task<int> {
    return 1
}

async fn add(m: AsyncMutex<int>, by: int) Task<int> {
    using let g = await m.lock() {
        let v = *g
        let gap = await pause();
        *g = v + by + gap - 1
    }
    return by
}

fn main() {
    let m = AsyncMutex.new(0)
    let a = Task.spawn(add(m, 3))
    let b = Task.spawn(add(m, 4))
    println(a.join() + b.join())
    using let g = m.try_lock() {
        println(*g)
    }
}
```

The guard of a `Mutex` is still refused across an `await`, whichever way it was taken
([TYPE-154](../errors/type.md#type-154)).

<!-- ubel-test: error TYPE-154 -->
```ubel
async fn pause() Task<int> {
    return 1
}

async fn work(m: Mutex<int>) Task<int> {
    using let g = m.try_lock() {
        let gap = await pause()
    }
    return 0
}

fn main() {
}
```

A task that awaits a lock it already holds, directly or through an awaited task, gets an error and not a hang. A
spawned task that needs a lock that the task which spawned and joins it holds waits for good, and nothing detects
that. The lock of an `AsyncMutex` is a task, so leaving the `await` out leaves a `Task` where a guard is needed
([TYPE-114](../errors/type.md#type-114)), and a `Condvar` waits under a `MutexGuard` only.

<!-- ubel-test: error TYPE-114 -->
```ubel
fn main() {
    let m = AsyncMutex.new(0)
    using let k = m.lock() {
        let v = *k
    }
}
```

## Scopes

A scope is a block that waits for the tasks started in it. `Task.scope()` opens one and `using` binds it, so
that the end of the block waits for every task started with `s.spawn(task)`, awaited or not. `s.spawn` gives
the task back, so it can still be joined inside the block.

<!-- ubel-test: run -->
```ubel
async fn double(n: int) Task<int> {
    return n * 2
}

fn main() {
    using let s = Task.scope() {
        let a = s.spawn(double(1))
        let b = s.spawn(double(2))
        println(a.join() + b.join())
    }
    println("every task of the scope has ended")
}
```

A scope cannot be written as a type, so it cannot be passed to a function, kept in a field or taken by a task:
the block that opened it is the only place that spawns into it. It is neither `Send` nor `Sync`.
`Task.scope()` that no `using` binds is `TYPE-156`.

### Borrowing from the block

A task of a scope may borrow shared data from the block, because the block waits for the task and the borrow
cannot outlive what it points to. The borrow is `&x`, the type has to be `Sync`, and it is written where the task
is built: `s.spawn(read(&x))`. Anything else is `TYPE-147`: a mutable borrow, a borrow of a type that is not
`Sync`, and a task built earlier that carries a borrow and is spawned by name.

<!-- ubel-test: run -->
```ubel
struct Data {
    n: int,
}
impl Send for Data { }
impl Sync for Data { }

async fn read(d: &Data) Task<int> {
    return d.n
}

fn main() {
    let mut x = Data { n = 41 }
    using let s = Task.scope() {
        let a = s.spawn(read(&x))
        println(a.join() + 1)
    }
    x.n = 7
    println(x.n)
}
```

From the spawn to the end of the block, the block may read `x` but may not write to it or borrow it mutably
(`TYPE-157`). A spawn inside a loop lends from the start of the loop. After the block the data is the block's
again, as the last line above shows. In the interpreter the task is handed a copy of what it borrows. A value of
a `Sync` type is only read through a borrow, so a copy cannot be told from the borrow itself.

### Failures

A `fail` of a task reaches the code that awaits it as a `fail`, and a panic is re-raised at the await.
`t.capture()` is the same task with the panic handed back as a failure that carries the message, so it can be
caught like any other. A task whose result is already `T!` keeps its type.

<!-- ubel-test: run -->
```ubel
async fn boom() Task<int> {
    panic("kaboom")
}

fn main() {
    try {
        let v = Task.spawn(boom()).capture().join()?
        println("not reached")
    } catch (e) {
        println($"caught {e}")
    }
}
```

In a scope, a task that nobody awaited and that failed or panicked raises its failure when the block ends, the
first one by the order of the spawns. A failure that an `await` already took is not raised a second time. A task
of a scope that fails or panics also cancels the tasks beside it, and a block that ends in a failure, a panic or
a cancellation cancels the tasks it started.

### Cancelling

`t.cancel()` asks a running task to stop, `s.cancel()` asks every task of a scope, and `Task.cancelled()` tells
the running task whether it was asked. A cancelled task stops at its next `await`, at its next
`Task.cancelled()` check and in every wait: a channel, a lock, a condition variable, a semaphore, a barrier, a
timed receive and a `join`. It unwinds the way a panic does, so a `using` cleanup runs, but it is no error. A task
cancelled before it starts never runs. A loop that neither awaits nor waits has to ask `Task.cancelled()` itself.

<!-- ubel-test: run -->
```ubel
async fn waits(ready: Channel<int>, ch: Channel<int>) Task<int> {
    ready.send(1)
    let v = ch.recv()
    return 1
}

fn main() {
    let ready = Channel.new()
    let ch = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(waits(ready, ch))
        let go = ready.recv()
        t.cancel()
    }
    println("the task stopped waiting and the block ended")
}
```

Awaiting a cancelled task raises the cancellation in the awaiting task. A scope absorbs the cancellation of its own
tasks, or raises the failure that caused it. Where nothing absorbs it, in `main`, the program ends with a message
that starts with `cancelled:`. Cancelling a task cancels the scopes it opened and the tasks in them.

### A task that nobody awaits

A task started with `Task.spawn` whose handle is dropped without an `await` or a `join` has no one to hand a panic
or a `fail` to. The program goes on and the failure is reported to the error output, as `a task panicked and
nobody awaited it: boom` or `a task failed and nobody awaited it: negative`. A host can send the reports
elsewhere (`interpreter::detached::set_reporter`). The tasks of a scope are not reported, because the end of the
block raises their failures.

## Async methods in traits

A method of a trait may be `async`, with a body (a default) or without one. The signature is written like the one
of an async function: `async fn run(self) Task<int>`. A call has the type `Task<int>` and is cold like every async
call, so nothing runs until the task is awaited or spawned. That holds for a call on a concrete type, through a
type parameter that has the trait as its bound and through a `dyn` value. The method that runs is the one of the
value's own type.

<!-- ubel-test: run -->
```ubel
trait Job {
    async fn run(self) Task<int>

    async fn twice(self) Task<int> {
        let a = await self.run()
        return a * 2
    }
}

struct Add {
    n: int,
}
impl Send for Add { }
impl Job for Add {
    async fn run(self) Task<int> {
        return self.n + 1
    }
}

async fn through<T: Job>(j: T) Task<int> {
    return await j.twice()
}

async fn through_dyn(j: dyn Job) Task<int> {
    return await j.run()
}

fn main() {
    println(Add { n = 4 }.run().join())
    println(Task.spawn(through(Add { n = 4 })).join())
    println(Task.spawn(through_dyn(Add { n = 1 })).join())
}
```

An impl repeats the `async` of its trait method, and a plain method of the trait is implemented by a plain method.
A plain method that only returns a task does not implement an async one ([TYPE-125](../errors/type.md#type-125)),
because the word is part of the signature.

<!-- ubel-test: error TYPE-125 -->
```ubel
trait Job {
    async fn go(self) Task<int>
}

struct Work {
    n: int,
}

async fn one() Task<int> {
    return 1
}

impl Job for Work {
    fn go(self) Task<int> { return Task.spawn(one()) }
}

fn main() void {
}
```

The task of a call through a bound or a `dyn` can be given to `Task.spawn` and `s.spawn` when the receiver, the
arguments and the result are `Send`, as for a call of an async function (see [What Task.spawn asks
for](#what-taskspawn-asks-for)). A type parameter is `Send` through a bound (`T: Job + Send`). A `dyn` is `Send`
when its trait has `Send` as a supertrait, and every type that implements the trait then needs an `impl Send`.

<!-- ubel-test: run -->
```ubel
trait Job: Send {
    async fn run(self) Task<int>
}

struct Add {
    n: int,
}
impl Send for Add { }
impl Job for Add {
    async fn run(self) Task<int> {
        return self.n + 1
    }
}

fn spawn_dyn(j: dyn Job) int {
    return Task.spawn(j.run()).join()
}

fn spawn_bound<T: Job + Send>(j: T) int {
    return Task.spawn(j.run()).join()
}

fn main() {
    println(spawn_dyn(Add { n = 4 }))
    println(spawn_bound(Add { n = 9 }))
}
```

Without the bound the spawn is [TYPE-147](../errors/type.md#type-147), and the suggestion names the bound or the
supertrait.

<!-- ubel-test: error TYPE-147 -->
```ubel
trait Job {
    async fn run(self) Task<int>
}

fn go<T: Job>(j: T) int {
    return Task.spawn(j.run()).join()
}

fn main() {
}
```

A trait with an async method can still be used as a `dyn`, because the result `Task<int>` does not mention
`Self`. A result that does, `Task<Self>`, keeps the trait out of `dyn` like any method that returns `Self`
([TYPE-138](../errors/type.md#type-138)). A method keeps the tier of its trait. In the interpreter a call through a
`dyn` allocates nothing extra. The native backend does not build async code yet, and the box that a `dyn` call
needs there, with the note at the call site in LOW, belongs to that work.

## The decided design (the async core, real threads, `SyncShared`, `Atomic`, `Mutex`, `RwLock`, `Channel`, `Condvar`, `Semaphore` and `Barrier` are built)

The record is `docs/ASYNC_SYNC_DESIGN.md`. In brief, the decisions are:

- **Real parallelism.** Tasks run at the same time on several OS threads, in
  the interpreter as well as in native code, on a built-in thread pool that an
  engine can replace. A single-threaded event loop does not meet the
  requirement.
- **All three tiers.** `async` and `await` work in HIGH, MID and LOW, not only
  in HIGH. In MID and LOW the primary way to start parallel work is a scoped
  one, so borrowed data cannot outlive the work.
- **Cold tasks, compiler-generated state machines.** Calling an async function
  does nothing until the task is awaited or spawned, and a task suspends as a
  state machine rather than on its own stack.
- **A compile-time rule for sharing.** Only values that are safe to send cross
  into a task. Ordinary HIGH data such as a `List` is copied at the boundary;
  sharing goes through `SyncShared`, channels, atomics and the lock types.
- **`SyncShared<T>`.** Shared ownership with a built-in lock in one wrapper, created in
  every tier (built, 2026-11-29; see [Sharing with SyncShared](#sharing-with-syncshared)).
- **Synchronisation primitives.** A Rust-like set: `Mutex`, `RwLock`, `AsyncMutex`,
  `Condvar`, `Semaphore`, `Barrier`, `Atomic` and `Channel`, with lock guards
  written as `using` blocks and forbidden across an `await` (the guard of an `AsyncMutex` excepted).
- **The playground.** The browser build has no threads, so starting parallel
  work there is an error.

The async core, the `using` cleanup and tasks on real threads, on a pool an engine can replace, are built (see
[Generics and traits](./generics-traits.md#cleanup-with-using-and-dispose) for `using`). Delivery
continues with scopes, cancellation and failure capture. The sharing rule (`Send`, `Sync`, the
`Task.spawn` check) and `SyncShared` are built. [Project Status](../project-status.md) tracks it, and this guide
grows as those land.
