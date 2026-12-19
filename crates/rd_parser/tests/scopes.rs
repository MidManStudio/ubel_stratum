//! Scopes, cancellation and failure capture (docs/ASYNC_SYNC_DESIGN.md, AS6).
//!
//! `using let s = Task.scope() { .. }` opens a scope. A task started with `s.spawn(task)` is waited for
//! by the end of the block, may borrow shared data of a `Sync` type from the block (`s.spawn(work(&x))`),
//! and is cancelled with the block. A task that fails or panics cancels the tasks beside it. A task stops
//! at its next `await`, its next `Task.cancelled()` check and in every wait (a channel, a lock, a
//! `Condvar`, a `Semaphore`, a `Barrier`, a `join`), running its `using` cleanups on the way. `t.capture()`
//! hands a panic back as a failure. The cancel flags and the waits are unit tested in
//! `interpreter/cancel.rs` and `interpreter/park.rs`; this file runs whole programs and checks the two
//! diagnostics (`TYPE-156`, `TYPE-157`) and the scoped wording of `TYPE-147`.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn codes(source: &str) -> (Stage, Vec<&'static str>) {
    let report = check_source(source);
    let codes = report.diagnostics.iter().map(|d| d.code).collect();
    (report.stage, codes)
}

fn is_clean(source: &str) -> bool {
    matches!(check_source(source).stage, Stage::Clean)
}

fn messages(source: &str) -> Vec<String> {
    check_source(source).diagnostics.iter().map(|d| d.message.clone()).collect()
}

fn suggestions(source: &str) -> Vec<Option<String>> {
    check_source(source).diagnostics.iter().map(|d| d.suggestion.clone()).collect()
}

fn run_with(source: &str, workers: usize) -> (String, Result<(), String>) {
    assert!(is_clean(source), "program should check clean: {:?}", codes(source).1);
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string())
        .unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, source.to_string())
        .unwrap_or_else(|_| panic!("source should pass sema"));

    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(ctx.int_literal_types);
    interp.set_trait_call_sites(ctx.trait_call_sites);
    interp.set_worker_count(workers);
    let result = interp.run_program(&program).map(|_| ());
    let output = ubel_stratum::builtins::global::io::take_captured_output();
    (output, result)
}

fn run(source: &str, workers: usize) -> String {
    let (output, result) = run_with(source, workers);
    result.unwrap_or_else(|e| panic!("program should finish, ended with: {e}"));
    output
}

fn panic_text(source: &str, workers: usize) -> String {
    run_with(source, workers).1.expect_err("program should panic")
}


const SYNC_DATA: &str = r#"struct Data {
    n: int,
}
impl Send for Data { }
impl Sync for Data { }

async fn read(d: &Data) Task<int> {
    return d.n
}
"#;

fn with_data(main: &str) -> String {
    format!("{SYNC_DATA}\n{main}")
}

// ── Checking ────────────────────────────────────────────────────────────────

#[test]
fn a_scope_that_is_not_bound_by_using_is_refused() {
    let src = "fn main() void {\n    let s = Task.scope()\n}\n";
    assert_eq!(codes(src).1, vec!["TYPE-156"]);
    assert!(messages(src)[0].contains("has to be bound by `using`"));
    assert_eq!(
        suggestions(src)[0].as_deref(),
        Some("bind the scope with `using`: `using let s = Task.scope() { ... }`")
    );
}

#[test]
fn a_scope_bound_by_using_is_clean() {
    let src = "async fn work() Task<int> {\n    return 1\n}\nfn main() void {\n    using let s = Task.scope() {\n        s.spawn(work())\n    }\n}\n";
    assert!(is_clean(src), "{:?}", codes(src).1);
}

#[test]
fn a_task_of_a_scope_may_borrow_shared_data_of_a_sync_type() {
    let src = with_data("fn main() void {\n    let x = Data { n = 1 }\n    using let s = Task.scope() {\n        s.spawn(read(&x))\n    }\n}\n");
    assert!(is_clean(&src), "{:?}", codes(&src).1);
}

#[test]
fn task_spawn_still_refuses_a_borrow_and_says_task_spawn() {
    let src = with_data("fn main() void {\n    let x = Data { n = 1 }\n    Task.spawn(read(&x))\n}\n");
    assert_eq!(codes(&src).1, vec!["TYPE-147"]);
    assert!(messages(&src)[0].starts_with("`Task.spawn` needs a task that is `Send`"));
}

#[test]
fn a_task_of_a_scope_may_not_borrow_mutably() {
    let src = format!(
        "{SYNC_DATA}\nasync fn bump(d: &mut Data) Task<int> {{\n    return 1\n}}\nfn main() void {{\n    let mut x = Data {{ n = 1 }}\n    using let s = Task.scope() {{\n        s.spawn(bump(&mut x))\n    }}\n}}\n"
    );
    assert_eq!(codes(&src).1, vec!["TYPE-147"]);
    let m = &messages(&src)[0];
    assert!(m.starts_with("`s.spawn` needs a task that is `Send` or only borrows shared data of a `Sync` type"), "{m}");
    assert!(m.contains("is a mutable borrow, `&mut Data`"), "{m}");
}

#[test]
fn a_task_of_a_scope_may_not_borrow_a_type_that_is_not_sync() {
    let src = r#"struct Plain {
    n: int,
}
async fn peek(p: &Plain) Task<int> {
    return p.n
}
fn main() void {
    let p = Plain { n = 1 }
    using let s = Task.scope() {
        s.spawn(peek(&p))
    }
}
"#;
    assert_eq!(codes(src).1, vec!["TYPE-147"]);
    assert!(messages(src)[0].contains("borrows `Plain`, which is not `Sync`"));
    assert_eq!(
        suggestions(src)[0].as_deref(),
        Some("make everything the task takes `Send` (an `impl Send` for a struct or an enum), borrow only shared data (`&x`) of a `Sync` type, or build the task where it is spawned: `s.spawn(work(&x))`")
    );
}

#[test]
fn a_task_that_borrows_is_spawned_where_it_is_built() {
    let src = with_data("fn main() void {\n    let x = Data { n = 1 }\n    using let s = Task.scope() {\n        let t = read(&x)\n        s.spawn(t)\n    }\n}\n");
    assert_eq!(codes(&src).1, vec!["TYPE-147"]);
    assert!(messages(&src)[0].contains("a borrow can go into a task only where the task is built"), "{:?}", messages(&src));
}

#[test]
fn a_write_to_borrowed_data_after_the_spawn_is_refused() {
    let src = with_data("fn main() void {\n    let mut x = Data { n = 1 }\n    using let s = Task.scope() {\n        s.spawn(read(&x))\n        x.n = 5\n    }\n}\n");
    assert_eq!(codes(&src).1, vec!["TYPE-157"]);
    assert!(messages(&src)[0].starts_with("cannot write to `x.n` while a task of this scope borrows it"));
    assert_eq!(
        suggestions(&src)[0].as_deref(),
        Some("change the data after the block, or give the task a copy (`s.spawn(work(x))` instead of `s.spawn(work(&x))`)")
    );
}

#[test]
fn a_mutable_borrow_and_a_whole_assignment_of_borrowed_data_are_refused() {
    let src = with_data("fn main() void {\n    let mut x = Data { n = 1 }\n    using let s = Task.scope() {\n        s.spawn(read(&x))\n        let r = &mut x\n        x = Data { n = 9 }\n    }\n}\n");
    assert_eq!(codes(&src).1, vec!["TYPE-157", "TYPE-157"]);
    let m = messages(&src);
    assert!(m[0].starts_with("cannot mutably borrow `x`"), "{}", m[0]);
    assert!(m[1].starts_with("cannot write to `x`"), "{}", m[1]);
}

#[test]
fn a_write_before_the_spawn_to_another_place_after_the_block_and_a_read_are_fine() {
    let src = with_data("fn main() void {\n    let mut x = Data { n = 1 }\n    let mut y = Data { n = 2 }\n    using let s = Task.scope() {\n        x.n = 0\n        s.spawn(read(&x))\n        y.n = 3\n        println(x.n)\n        s.spawn(read(&x))\n    }\n    x.n = 7\n}\n");
    assert!(is_clean(&src), "{:?}", codes(&src).1);
}

#[test]
fn a_spawn_in_a_loop_lends_from_the_start_of_the_loop() {
    let src = with_data("fn main() void {\n    let mut x = Data { n = 1 }\n    using let s = Task.scope() {\n        for i in 0 .. 3 {\n            x.n = i\n            s.spawn(read(&x))\n        }\n    }\n}\n");
    assert_eq!(codes(&src).1, vec!["TYPE-157"]);
}

#[test]
fn the_methods_of_a_scope_and_a_task_handle_are_checked() {
    let src = r#"async fn work() Task<int> {
    return 1
}
fn main() void {
    using let s = Task.scope() {
        s.nonsense()
        s.cancel(1)
        s.spawn(5)
        s.spawn(work(), work())
        let t = s.spawn(work())
        t.cancel(1)
        let b: int = Task.cancelled()
        let c: Task<int> = t.capture()
    }
}
"#;
    assert_eq!(
        codes(src).1,
        vec!["TYPE-104", "TYPE-102", "TYPE-101", "TYPE-102", "TYPE-102", "TYPE-101", "TYPE-101"]
    );
}

#[test]
fn a_scope_cannot_be_taken_by_a_task() {
    let src = r#"fn main() void {
    using let s = Task.scope() {
        Task.spawn(async { s.cancel() })
    }
}
"#;
    assert_eq!(codes(src).1, vec!["TYPE-147"]);
    assert!(messages(src)[0].contains("which is not `Send`"));
}

// ── Running: waiting and results ────────────────────────────────────────────

#[test]
fn the_end_of_the_block_waits_for_every_task_and_results_come_by_join() {
    let src = r#"async fn double(n: int) Task<int> {
    return n * 2
}
fn main() void {
    using let s = Task.scope() {
        let a = s.spawn(double(1))
        let b = s.spawn(double(2))
        println(a.join() + b.join())
    }
    println("done")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "6\ndone\n", "at {workers} workers");
    }
}

#[test]
fn tasks_nobody_awaited_have_ended_when_the_block_has() {
    let src = r#"async fn bump(c: Atomic<int>) Task<int> {
    c.fetch_add(1)
    return 1
}
fn main() void {
    let c = Atomic.new(0)
    using let s = Task.scope() {
        for i in 0 .. 6 {
            s.spawn(bump(c))
        }
    }
    println(c.load())
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "6\n", "at {workers} workers");
    }
}

#[test]
fn a_task_of_a_scope_reads_borrowed_data() {
    let src = with_data("fn main() void {\n    let mut x = Data { n = 41 }\n    using let s = Task.scope() {\n        let a = s.spawn(read(&x))\n        println(a.join() + 1)\n    }\n    x.n = 7\n    println(x.n)\n}\n");
    for workers in [1, 2, 4] {
        assert_eq!(run(&src, workers), "42\n7\n", "at {workers} workers");
    }
}

// ── Running: failure ────────────────────────────────────────────────────────

#[test]
fn a_panic_of_a_task_nobody_awaited_is_raised_when_the_block_ends() {
    let src = r#"async fn boom(n: int) Task<int> {
    if n > 1 {
        panic("boom")
    }
    return n
}
fn main() void {
    using let s = Task.scope() {
        s.spawn(boom(1))
        s.spawn(boom(2))
    }
    println("not reached")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(panic_text(src, workers), "panic: boom", "at {workers} workers");
    }
}

#[test]
fn a_failure_of_a_task_nobody_awaited_is_raised_when_the_block_ends() {
    let src = r#"async fn checked(n: int) Task<int!> {
    if n < 0 {
        fail "negative"
    }
    return n + 1
}
fn main() void {
    using let s = Task.scope() {
        s.spawn(checked(-1))
    }
}
"#;
    assert_eq!(panic_text(src, 2), "unhandled fail: negative");
}

#[test]
fn a_failure_that_an_await_took_is_not_raised_again_at_the_end() {
    let src = r#"async fn checked(n: int) Task<int!> {
    if n < 0 {
        fail "negative"
    }
    return n + 1
}
fn main() void {
    using let s = Task.scope() {
        let t = s.spawn(checked(-1))
        try {
            let v = t.join()?
            println("not reached")
        } catch (e) {
            println("caught")
        }
    }
    println("after")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "caught\nafter\n", "at {workers} workers");
    }
}

#[test]
fn capture_hands_a_panic_back_as_a_failure() {
    let src = r#"async fn boom() Task<int> {
    panic("kaboom")
}
fn main() void {
    let t = Task.spawn(boom())
    try {
        let v = t.capture().join()?
        println("not reached")
    } catch (e) {
        println($"caught {e}")
    }
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "caught kaboom\n", "at {workers} workers");
    }
}

#[test]
fn a_panic_that_nobody_captured_is_still_raised_at_the_await() {
    let src = "async fn boom() Task<int> {\n    panic(\"kaboom\")\n}\nfn main() void {\n    Task.spawn(boom()).join()\n}\n";
    assert_eq!(panic_text(src, 2), "panic: kaboom");
}

// ── Running: cancellation ───────────────────────────────────────────────────

#[test]
fn a_failing_task_cancels_the_task_beside_it_that_waits_for_ever() {
    let src = r#"async fn waiter(ch: Channel<int>) Task<int> {
    let v = ch.recv()
    return 1
}
async fn failer() Task<int> {
    panic("sibling failed")
}
fn main() void {
    let ch = Channel.new()
    using let s = Task.scope() {
        s.spawn(waiter(ch))
        s.spawn(failer())
    }
    println("not reached")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(panic_text(src, workers), "panic: sibling failed", "at {workers} workers");
    }
}

#[test]
fn a_cancelled_task_runs_its_cleanups_and_the_scope_ends() {
    let src = r#"struct Cleanup {
    name: string,
}
impl Dispose for Cleanup {
    fn dispose(self) {
        println($"cleanup {self.name}")
    }
}
async fn child(ready: Channel<int>, ch: Channel<int>) Task<int> {
    using let c = Cleanup { name = "child" } {
        ready.send(1)
        let v = ch.recv()
    }
    return 1
}
fn main() void {
    let ready = Channel.new()
    let ch = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(child(ready, ch))
        let go = ready.recv()
        t.cancel()
    }
    println("scope ended")
}
"#;
    // The cleanup runs on the worker while the block waits, so it is always before the last line.
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "cleanup child\nscope ended\n", "at {workers} workers");
    }
}

#[test]
fn a_task_that_checks_task_cancelled_stops() {
    let src = r#"async fn spin(ready: Channel<int>) Task<int> {
    ready.send(1)
    let mut n = 0
    while Task.cancelled() == false {
        n += 1
    }
    return n
}
fn main() void {
    println(Task.cancelled())
    let ready = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(spin(ready))
        let go = ready.recv()
        t.cancel()
    }
    println("scope ended")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "false\nscope ended\n", "at {workers} workers");
    }
}

#[test]
fn a_panic_in_the_block_cancels_the_tasks_that_spin() {
    let src = r#"async fn spin(ready: Channel<int>) Task<int> {
    ready.send(1)
    while Task.cancelled() == false {
    }
    return 0
}
fn main() void {
    let ready = Channel.new()
    using let s = Task.scope() {
        s.spawn(spin(ready))
        let go = ready.recv()
        panic("body failed")
    }
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(panic_text(src, workers), "panic: body failed", "at {workers} workers");
    }
}

#[test]
fn a_scope_absorbs_the_cancellation_of_a_task_that_the_block_awaited() {
    let src = r#"async fn waiter(ready: Channel<int>, ch: Channel<int>) Task<int> {
    ready.send(1)
    let v = ch.recv()
    return 1
}
fn main() void {
    let ready = Channel.new()
    let ch = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(waiter(ready, ch))
        let go = ready.recv()
        t.cancel()
        let r = t.join()
        println("not reached")
    }
    println("absorbed")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "absorbed\n", "at {workers} workers");
    }
}

#[test]
fn awaiting_a_cancelled_task_where_no_scope_absorbs_it_ends_the_program_with_cancelled() {
    let src = r#"async fn waiter(ready: Channel<int>, ch: Channel<int>) Task<int> {
    ready.send(1)
    let v = ch.recv()
    return 1
}
fn main() void {
    let ready = Channel.new()
    let ch = Channel.new()
    let t = Task.spawn(waiter(ready, ch))
    let go = ready.recv()
    t.cancel()
    t.join()
}
"#;
    for workers in [1, 2] {
        assert!(panic_text(src, workers).starts_with("cancelled:"), "at {workers} workers");
    }
}

#[test]
fn cancelling_a_task_cancels_the_scope_it_opened() {
    let src = r#"async fn idle(ready: Channel<int>, sem: Semaphore) Task<int> {
    ready.send(1)
    sem.acquire()
    return 0
}
async fn outer(ready: Channel<int>) Task<int> {
    let sem = Semaphore.new(0)
    using let inner = Task.scope() {
        inner.spawn(idle(ready, sem))
        inner.spawn(idle(ready, sem))
        sem.acquire()
    }
    return 0
}
fn main() void {
    let ready = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(outer(ready))
        let a = ready.recv()
        let b = ready.recv()
        t.cancel()
    }
    println("nested scope ended")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "nested scope ended\n", "at {workers} workers");
    }
}

#[test]
fn a_cancelled_wait_for_a_lock_stops_waiting() {
    let src = r#"async fn waiter(ready: Channel<int>, m: Mutex<int>) Task<int> {
    ready.send(1)
    using let g = m.lock() {
        *g += 1
    }
    return 1
}
fn main() void {
    let ready = Channel.new()
    let m = Mutex.new(0)
    using let held = m.lock() {
        using let s = Task.scope() {
            let t = s.spawn(waiter(ready, m))
            let go = ready.recv()
            t.cancel()
        }
        println("scope ended while the lock was held")
    }
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "scope ended while the lock was held\n", "at {workers} workers");
    }
}

#[test]
fn a_task_cancelled_in_cv_wait_takes_its_lock_again_before_it_unwinds() {
    let src = r#"async fn waiter(ready: Channel<int>, m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        ready.send(1)
        cv.wait(g)
    }
    return 1
}
fn main() void {
    let ready = Channel.new()
    let m = Mutex.new(0)
    let cv = Condvar.new()
    using let s = Task.scope() {
        let t = s.spawn(waiter(ready, m, cv))
        let go = ready.recv()
        t.cancel()
    }
    using let g = m.lock() {
        println("the lock is free again")
    }
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "the lock is free again\n", "at {workers} workers");
    }
}

#[test]
fn a_cancelled_wait_at_a_semaphore_a_barrier_and_a_timed_receive_stops() {
    let src = r#"async fn at_semaphore(ready: Channel<int>, sem: Semaphore) Task<int> {
    ready.send(1)
    sem.acquire()
    return 1
}
async fn at_barrier(ready: Channel<int>, b: Barrier) Task<int> {
    ready.send(1)
    let leader = b.wait()
    return 1
}
async fn at_recv(ready: Channel<int>, ch: Channel<int>) Task<int> {
    ready.send(1)
    let v = ch.recv_timeout(Duration.millis(600000))
    return 1
}
fn main() void {
    let ready = Channel.new()
    let sem = Semaphore.new(0)
    let b = Barrier.new(2)
    let ch = Channel.new()
    using let s = Task.scope() {
        let t1 = s.spawn(at_semaphore(ready, sem))
        let t2 = s.spawn(at_barrier(ready, b))
        let t3 = s.spawn(at_recv(ready, ch))
        let a = ready.recv()
        let c = ready.recv()
        let d = ready.recv()
        s.cancel()
    }
    println("all three stopped")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "all three stopped\n", "at {workers} workers");
    }
}

#[test]
fn a_task_spawned_into_a_cancelled_scope_never_runs() {
    let src = r#"async fn mark(c: Atomic<int>) Task<int> {
    c.fetch_add(1)
    return 1
}
fn main() void {
    let c = Atomic.new(0)
    using let s = Task.scope() {
        s.cancel()
        s.spawn(mark(c))
        s.spawn(mark(c))
    }
    println(c.load())
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "0\n", "at {workers} workers");
    }
}

#[test]
fn a_cancelled_task_stops_at_its_next_await() {
    let src = r#"async fn inner() Task<int> {
    return 1
}
async fn child(ready: Channel<int>, done: Atomic<int>) Task<int> {
    ready.send(1)
    while Task.cancelled() == false {
    }
    let v = await inner()
    done.fetch_add(1)
    return v
}
fn main() void {
    let ready = Channel.new()
    let done = Atomic.new(0)
    using let s = Task.scope() {
        s.spawn(child(ready, done))
        let go = ready.recv()
        s.cancel()
    }
    println(done.load())
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "0\n", "at {workers} workers");
    }
}

#[test]
fn a_cancelled_task_waits_for_the_tasks_of_its_own_scope_before_it_ends() {
    let src = r#"async fn slow_after_cancel(ready: Channel<int>, done: Atomic<int>) Task<int> {
    ready.send(1)
    while Task.cancelled() == false {
    }
    let mut i = 0
    while i < 200000 {
        i += 1
    }
    done.fetch_add(1)
    return 0
}
async fn outer(ready: Channel<int>, done: Atomic<int>) Task<int> {
    using let inner = Task.scope() {
        inner.spawn(slow_after_cancel(ready, done))
        let sem = Semaphore.new(0)
        sem.acquire()
    }
    return 0
}
fn main() void {
    let ready = Channel.new()
    let done = Atomic.new(0)
    using let s = Task.scope() {
        let t = s.spawn(outer(ready, done))
        let go = ready.recv()
        t.cancel()
    }
    println(done.load())
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "1\n", "at {workers} workers");
    }
}

#[test]
fn cancelling_a_task_reaches_the_tasks_of_its_scope_while_the_block_is_busy() {
    // The block of `outer` neither awaits nor waits: only the link from the token of the scope to the
    // token of `outer` can stop the child that it waits for. A spinning task takes a worker for good, so
    // this needs two workers at least.
    let src = r#"async fn child(ready: Channel<int>, done: Atomic<int>) Task<int> {
    ready.send(1)
    while Task.cancelled() == false {
    }
    done.fetch_add(1)
    return 0
}
async fn outer(ready: Channel<int>, done: Atomic<int>) Task<int> {
    using let inner = Task.scope() {
        inner.spawn(child(ready, done))
        while done.load() == 0 {
        }
    }
    return 0
}
fn main() void {
    let ready = Channel.new()
    let done = Atomic.new(0)
    using let s = Task.scope() {
        let t = s.spawn(outer(ready, done))
        let go = ready.recv()
        t.cancel()
    }
    println(done.load())
}
"#;
    for workers in [2, 4] {
        assert_eq!(run(src, workers), "1\n", "at {workers} workers");
    }
}

#[test]
fn a_task_cancelled_while_it_joins_another_task_stops_waiting() {
    let src = r#"async fn child(ch: Channel<int>) Task<int> {
    let v = ch.recv()
    return 1
}
async fn outer(ready: Channel<int>, ch: Channel<int>) Task<int> {
    let c = Task.spawn(child(ch))
    ready.send(1)
    return c.join()
}
fn main() void {
    let ready = Channel.new()
    let ch = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(outer(ready, ch))
        let go = ready.recv()
        t.cancel()
    }
    ch.send(1)
    println("outer stopped while it joined")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "outer stopped while it joined\n", "at {workers} workers");
    }
}

#[test]
fn what_a_spawn_writes_in_its_own_arguments_is_not_a_change_by_the_block() {
    let src = format!(
        "{SYNC_DATA}\nasync fn pair(a: &Data, b: &mut Data) Task<int> {{\n    return 1\n}}\nfn main() void {{\n    let mut x = Data {{ n = 1 }}\n    using let s = Task.scope() {{\n        s.spawn(pair(&x, &mut x))\n    }}\n}}\n"
    );
    assert_eq!(codes(&src).1, vec!["TYPE-147"], "the mutable borrow is refused once, as a borrow into a task");
}

#[test]
fn a_task_of_a_scope_may_not_borrow_a_type_that_is_send_but_not_sync() {
    let src = r#"struct OnlySend {
    n: int,
}
impl Send for OnlySend { }
async fn peek(p: &OnlySend) Task<int> {
    return p.n
}
fn main() void {
    let p = OnlySend { n = 1 }
    using let s = Task.scope() {
        s.spawn(peek(&p))
    }
}
"#;
    assert_eq!(codes(src).1, vec!["TYPE-147"]);
    assert!(messages(src)[0].contains("borrows `OnlySend`, which is not `Sync`"), "{:?}", messages(src));
}

#[test]
fn capture_keeps_the_type_of_a_task_that_already_fails_and_adds_the_failure_to_one_that_does_not() {
    let src = r#"async fn checked(n: int) Task<int!> {
    if n < 0 {
        fail "negative"
    }
    return n + 1
}
async fn plain() Task<int> {
    return 1
}
fn main() void {
    let a: Task<int!> = Task.spawn(checked(1)).capture()
    let b: Task<int!> = Task.spawn(plain()).capture()
}
"#;
    assert!(is_clean(src), "{:?}", codes(src).1);
}

#[test]
fn a_task_cancelled_while_it_joins_a_task_that_a_worker_runs_stops_waiting() {
    // The child has started on another worker before the join, so the join cannot run it inline and has
    // to wait for it: the wait is what the cancellation has to end. The child stays blocked, a task of
    // its own, until main lets it go.
    let src = r#"async fn child(started: Channel<int>, ch: Channel<int>) Task<int> {
    started.send(1)
    let v = ch.recv()
    return 1
}
async fn outer(ready: Channel<int>, started: Channel<int>, ch: Channel<int>) Task<int> {
    let c = Task.spawn(child(started, ch))
    let up = started.recv()
    ready.send(1)
    return c.join()
}
fn main() void {
    let ready = Channel.new()
    let started = Channel.new()
    let ch = Channel.new()
    using let s = Task.scope() {
        let t = s.spawn(outer(ready, started, ch))
        let go = ready.recv()
        t.cancel()
    }
    ch.send(1)
    println("outer stopped while it waited for the child")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "outer stopped while it waited for the child\n", "at {workers} workers");
    }
}

#[test]
fn a_task_cancelled_inside_its_own_scope_does_not_run_on_past_the_block() {
    // The scope absorbs the cancellation of its own tasks, but not the cancellation of the task that
    // opened it: that one keeps unwinding, so nothing after the block runs.
    let src = r#"async fn outer(ready: Channel<int>, after: Atomic<int>) Task<int> {
    let sem = Semaphore.new(0)
    using let inner = Task.scope() {
        ready.send(1)
        sem.acquire()
    }
    after.fetch_add(1)
    return 0
}
fn main() void {
    let ready = Channel.new()
    let after = Atomic.new(0)
    using let s = Task.scope() {
        let t = s.spawn(outer(ready, after))
        let go = ready.recv()
        t.cancel()
    }
    println(after.load())
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "0\n", "at {workers} workers");
    }
}
