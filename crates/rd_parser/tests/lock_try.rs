//! `try_lock`, the lock timeouts and what a `using` does with a guard that was not taken
//! (docs/ASYNC_SYNC_DESIGN.md, AS5e part 2).
//!
//! A `Mutex` has `try_lock()` and `lock_timeout(d)`, an `RwLock` has `try_read()`, `try_write()`,
//! `read_timeout(d)` and `write_timeout(d)`. A `try_*` call never waits; a `*_timeout` call waits for at
//! most the `Duration`. Each gives the same guard type as `lock()`, `read()` or `write()`, and each has to
//! be bound by `using` like them. When the lock could not be had, the guard is one that was not taken and
//! the `using` runs no body, so inside the body the guard is always held. The `.ubl` fixtures show whole
//! programs accepted, run or rejected. These tests pin what a fixture cannot see: that the body really
//! is skipped, that a skipped binding lets go of the ones before it, the exact wording of the run-time
//! refusals, and that every rejection reuses a code that already exists.
//!
//! An `AsyncMutex<T>` is a `Mutex` whose lock is awaited: `await m.lock()` and `await m.lock_timeout(d)`
//! take it, `m.try_lock()` is a plain call, and the guard is an `AsyncMutexGuard<T>` that a `using`
//! binds like any other and that may stay held across an `await` (no `TYPE-154`). The tests at the end
//! cover it.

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

/// Runs a program that has not been through sema, to reach a check the interpreter keeps for what
/// sema does not see.
fn run_unchecked(source: &str) -> Result<(), String> {
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string())
        .unwrap_or_else(|_| panic!("source should parse"));
    let mut interp = Interpreter::new(&arena);
    interp.set_worker_count(1);
    interp.run_program(&program).map(|_| ())
}

// ── Typing ──────────────────────────────────────────────────────────────────

#[test]
fn every_try_and_timed_form_is_typed_and_gives_the_guard_of_its_lock() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    let rw = RwLock.new(0)
    using let a = m.try_lock() { *a += 1; }
    using let b = m.lock_timeout(Duration.millis(5)) { let n: int = *b }
    using let c = rw.try_read() { let n: int = *c }
    using let d = rw.read_timeout(Duration.millis(5)) { let n: int = *d }
    using let e = rw.try_write() { *e = 2 }
    using let f = rw.write_timeout(Duration.millis(5)) { *f = 3 }
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_try_read_guard_and_a_read_timeout_guard_only_read() {
    let src = r#"fn main() void {
    let rw = RwLock.new(1)
    using let r = rw.try_read() { *r = 5 }
    using let s = rw.read_timeout(Duration.secs(1)) { *s = 6 }
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-153", "TYPE-153"]));
}

#[test]
fn a_try_or_timed_guard_that_is_not_bound_by_using_is_refused_and_the_help_shows_the_call() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    let rw = RwLock.new(0)
    let a = m.try_lock()
    let b = m.lock_timeout(Duration.secs(1))
    let c = rw.try_read()
    let d = rw.try_write()
    let e = rw.read_timeout(Duration.secs(1))
    let f = rw.write_timeout(Duration.secs(1))
}
"#;
    assert_eq!(codes(src).1, vec!["TYPE-152"; 6]);
    let help: Vec<String> = suggestions(src).into_iter().map(|s| s.expect("a suggestion")).collect();
    assert_eq!(
        help,
        vec![
            "bind the guard with `using`: `using let g = m.try_lock() { ... }`",
            "bind the guard with `using`: `using let g = m.lock_timeout(d) { ... }`",
            "bind the guard with `using`: `using let g = rw.try_read() { ... }`",
            "bind the guard with `using`: `using let g = rw.try_write() { ... }`",
            "bind the guard with `using`: `using let g = rw.read_timeout(d) { ... }`",
            "bind the guard with `using`: `using let g = rw.write_timeout(d) { ... }`",
        ]
    );
}

#[test]
fn the_timeout_takes_exactly_one_duration_and_a_try_takes_nothing() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    using let a = m.lock_timeout(5) { }
    using let b = m.lock_timeout() { }
    using let c = m.try_lock(1) { }
    using let d = m.lock_timeout(Duration.secs(1), Duration.secs(2)) { }
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-101", "TYPE-102", "TYPE-102", "TYPE-102"]));
    assert!(messages(src)[0].contains("expected `Duration`, found `int`"), "{:?}", messages(src));
}

#[test]
fn a_lock_has_only_its_own_forms() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    let rw = RwLock.new(0)
    using let a = m.try_read() { }
    using let b = rw.try_lock() { }
    using let c = rw.lock_timeout(Duration.secs(1)) { }
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-104", "TYPE-104", "TYPE-104"]));
}

#[test]
fn a_try_guard_held_across_await_is_still_refused() {
    let src = r#"async fn other() Task<int> { return 1 }
async fn f(m: Mutex<int>) Task<int> {
    using let g = m.try_lock() {
        let x = await other()
    }
    return 1
}
fn main() void { }
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-154"]));
}

// ── Running ─────────────────────────────────────────────────────────────────

#[test]
fn a_try_lock_that_gets_the_lock_runs_its_body_and_keeps_what_it_wrote() {
    let src = r#"fn main() void {
    let m = Mutex.new(1)
    using let g = m.try_lock() {
        *g = 7
    }
    using let h = m.lock_timeout(Duration.millis(10)) {
        let v = *h
        println($"{v}")
    }
}
"#;
    assert_eq!(run(src, 1), "7\n");
}

#[test]
fn a_try_lock_on_a_lock_this_task_holds_runs_no_body() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    let mut ran = 0
    using let g = m.lock() {
        using let a = m.try_lock() { ran = ran + 1 }
    }
    using let b = m.try_lock() { ran = ran + 10 }
    println($"{ran}")
}
"#;
    assert_eq!(run(src, 1), "10\n");
}

#[test]
fn a_try_lock_in_a_task_gets_nothing_while_the_lock_is_held_and_the_lock_once_it_is_not() {
    let src = r#"async fn probe(m: Mutex<int>) Task<int> {
    using let g = m.try_lock() {
        return 1
    }
    return 0
}

fn main() void {
    let m = Mutex.new(0)
    using let g = m.lock() {
        let held = Task.spawn(probe(m)).join()
        println($"{held}")
    }
    let free = Task.spawn(probe(m)).join()
    println($"{free}")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "0\n1\n", "at {workers} workers");
    }
}

#[test]
fn a_timeout_waits_as_long_as_asked_and_then_gives_up() {
    let src = r#"async fn patient(m: Mutex<int>) Task<int> {
    let began = Instant.now()
    using let g = m.lock_timeout(Duration.millis(40)) {
        return 2
    }
    if began.elapsed() >= Duration.millis(40) {
        return 0
    }
    return 1
}

fn main() void {
    let m = Mutex.new(0)
    using let g = m.lock() {
        let got = Task.spawn(patient(m)).join()
        println($"{got}")
    }
}
"#;
    assert_eq!(run(src, 1), "0\n");
}

#[test]
fn a_timeout_takes_the_lock_when_it_is_let_go_in_time() {
    let src = r#"async fn waiter(m: Mutex<int>, s: Semaphore) Task<int> {
    s.acquire()
    using let g = m.lock_timeout(Duration.secs(30)) {
        return *g
    }
    return -1
}

fn main() void {
    let m = Mutex.new(0)
    let s = Semaphore.new(0)
    let t = Task.spawn(waiter(m, s))
    using let g = m.lock() {
        *g = 5
        s.release()
    }
    println($"{t.join()}")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "5\n", "at {workers} workers");
    }
}

#[test]
fn a_binding_that_gets_nothing_lets_go_of_the_ones_taken_before_it() {
    let src = r#"fn main() void {
    let a = Mutex.new(0)
    let b = Mutex.new(0)
    let mut ran = 0
    using let hold = b.lock() {
        using let x = a.try_lock(), let y = b.try_lock() {
            ran = ran + 1
        }
        using let again = a.lock() {
            ran = ran + 10
        }
    }
    println($"{ran}")
}
"#;
    assert_eq!(run(src, 1), "10\n");
}

#[test]
fn an_rwlock_shares_try_read_and_keeps_try_write_out_while_it_is_read() {
    let src = r#"fn main() void {
    let rw = RwLock.new(1)
    let mut ran = 0
    using let r = rw.try_read() {
        using let r2 = rw.try_read() { ran = ran + 1 }
        using let w = rw.try_write() { ran = ran + 100 }
    }
    using let w2 = rw.try_write() {
        using let r3 = rw.try_read() { ran = ran + 1000 }
        ran = ran + 10
    }
    println($"{ran}")
}
"#;
    assert_eq!(run(src, 1), "11\n");
}

#[test]
fn a_zero_timeout_takes_a_free_lock() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    let rw = RwLock.new(0)
    let mut ran = 0
    using let a = m.lock_timeout(Duration.zero()) { ran = ran + 1 }
    using let b = rw.read_timeout(Duration.zero()) { ran = ran + 10 }
    using let c = rw.write_timeout(Duration.zero()) { ran = ran + 100 }
    println($"{ran}")
}
"#;
    assert_eq!(run(src, 1), "111\n");
}

#[test]
fn a_timeout_on_a_lock_the_task_holds_is_the_error_of_the_plain_call_not_a_wait() {
    let src = r#"fn main() void {
    let m = Mutex.new(1)
    using let g = m.lock() {
        using let k = m.lock_timeout(Duration.secs(30)) { println("never") }
    }
}
"#;
    let began = std::time::Instant::now();
    let text = panic_text(src, 1);
    assert!(text.contains("already locked by this task"), "{text}");
    assert!(began.elapsed() < std::time::Duration::from_secs(10), "it did not wait for the deadline");

    let src = r#"fn main() void {
    let rw = RwLock.new(1)
    using let r = rw.read() {
        using let w = rw.write_timeout(Duration.secs(30)) { println("never") }
    }
}
"#;
    assert!(panic_text(src, 1).contains("already read-locked by this task"));
}

#[test]
fn a_call_with_the_wrong_arguments_is_refused_by_the_interpreter_too() {
    let err = run_unchecked("fn main() void {\n    let m = Mutex.new(0)\n    using let g = m.lock_timeout(5) { }\n}\n")
        .unwrap_err();
    assert!(err.contains("`lock_timeout` takes a Duration, got int"), "{err}");
    let err = run_unchecked("fn main() void {\n    let m = Mutex.new(0)\n    using let g = m.lock_timeout() { }\n}\n")
        .unwrap_err();
    assert!(err.contains("`lock_timeout` takes one argument, the Duration to wait"), "{err}");
    let err = run_unchecked("fn main() void {\n    let m = Mutex.new(0)\n    using let g = m.try_lock(1) { }\n}\n")
        .unwrap_err();
    assert!(err.contains("`try_lock` takes no arguments"), "{err}");
}

#[test]
fn a_lock_taken_with_a_try_form_is_owned_so_asking_again_is_the_error_and_not_a_wait() {
    let src = r#"fn main() void {
    let m = Mutex.new(1)
    using let g = m.try_lock() {
        using let k = m.lock_timeout(Duration.secs(30)) { println("never") }
    }
}
"#;
    let began = std::time::Instant::now();
    assert!(panic_text(src, 1).contains("already locked by this task"));
    assert!(began.elapsed() < std::time::Duration::from_secs(10), "it did not wait for the deadline");

    let src = r#"fn main() void {
    let rw = RwLock.new(1)
    using let w = rw.try_write() {
        using let r = rw.read_timeout(Duration.secs(30)) { println("never") }
    }
}
"#;
    assert!(panic_text(src, 1).contains("already write-locked by this task"));
}

#[test]
fn a_read_timeout_gives_up_while_a_writer_holds_the_lock() {
    let src = r#"async fn patient_reader(rw: RwLock<int>) Task<int> {
    let began = Instant.now()
    using let r = rw.read_timeout(Duration.millis(40)) {
        return 2
    }
    if began.elapsed() >= Duration.millis(40) {
        return 0
    }
    return 1
}

fn main() void {
    let rw = RwLock.new(0)
    using let w = rw.write() {
        let got = Task.spawn(patient_reader(rw)).join()
        println($"{got}")
    }
    let free = Task.spawn(patient_reader(rw)).join()
    println($"{free}")
}
"#;
    assert_eq!(run(src, 1), "0\n2\n");
}

#[test]
fn the_bindings_after_the_first_that_gets_nothing_are_not_evaluated() {
    let src = r#"fn bump(c: Mutex<int>) int {
    using let g = c.lock() {
        *g += 1;
        return *g
    }
    return 0
}

fn main() void {
    let held = Mutex.new(0)
    let c = Mutex.new(0)
    using let hold = held.lock() {
        using let x = held.try_lock(), let y = bump(c) {
            println("never")
        }
    }
    using let g = c.lock() {
        println($"{*g}")
    }
}
"#;
    assert_eq!(run(src, 1), "0\n");
}

// ── AsyncMutex ──────────────────────────────────────────────────────────────

#[test]
fn every_async_mutex_form_is_typed_and_its_guard_may_cross_an_await() {
    let src = r#"async fn pause() Task<int> { return 1 }
async fn f(m: AsyncMutex<int>) Task<int> {
    using let a = await m.lock() {
        let gap = await pause()
        let n: int = *a + gap
    }
    using let b = await m.lock_timeout(Duration.millis(5)) {
        let gap = await pause()
    }
    using let c = m.try_lock() { let n: int = *c }
    return 0
}
fn main() void { }
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn an_awaited_lock_guard_that_is_not_bound_by_using_is_refused_and_the_help_shows_the_await() {
    let src = r#"async fn f(m: AsyncMutex<int>) Task<int> {
    let g = await m.lock()
    let h = await m.lock_timeout(Duration.secs(1))
    return 0
}
fn main() void { }
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-152", "TYPE-152"]));
    let help: Vec<String> = suggestions(src).into_iter().map(|s| s.expect("a suggestion")).collect();
    assert_eq!(
        help,
        vec![
            "bind the guard with `using`: `using let g = await m.lock() { ... }`",
            "bind the guard with `using`: `using let g = await m.lock_timeout(d) { ... }`",
        ]
    );
    assert!(messages(src)[0].starts_with("`await lock` gives a lock guard"), "{:?}", messages(src));
}

#[test]
fn the_lock_of_an_async_mutex_is_a_task_and_leaving_out_the_await_shows_that() {
    let src = r#"fn main() void {
    let m = AsyncMutex.new(0)
    using let k = m.lock() {
        let v = *k
    }
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-114"]));
    assert!(messages(src)[0].contains("Task<AsyncMutexGuard<"), "{:?}", messages(src));
}

#[test]
fn an_async_mutex_takes_the_same_arguments_as_the_others() {
    let src = r#"async fn f(m: AsyncMutex<int>) Task<int> {
    using let a = await m.lock(5) { }
    using let b = await m.lock_timeout() { }
    using let c = await m.lock_timeout(5) { }
    using let d = m.try_lock(1) { }
    return 0
}
fn main() void { }
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-102", "TYPE-102", "TYPE-101", "TYPE-102"]));
}

#[test]
fn the_lock_task_of_an_async_mutex_cannot_be_spawned_and_the_contents_must_be_send() {
    let src = r#"fn main() void {
    let m = AsyncMutex.new(0)
    let t = Task.spawn(m.lock())
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147"]));

    let src = r#"struct P { x: int }
fn main() void {
    let bad = AsyncMutex.new(P { x = 1 })
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-151"]));
    assert!(messages(src)[0].contains("`AsyncMutex.new`"), "{:?}", messages(src));
}

#[test]
fn a_condvar_waits_under_a_mutex_guard_and_not_an_async_mutex_guard() {
    let src = r#"async fn f(m: AsyncMutex<int>, cv: Condvar) Task<int> {
    using let g = await m.lock() {
        cv.wait(g)
    }
    return 0
}
fn main() void { }
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-101"]));
}

#[test]
fn a_plain_mutex_guard_is_still_refused_across_an_await() {
    let src = r#"async fn pause() Task<int> { return 1 }
async fn f(m: Mutex<int>) Task<int> {
    using let g = m.lock() {
        let gap = await pause()
    }
    return 0
}
fn main() void { }
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-154"]));
}

#[test]
fn an_async_mutex_keeps_the_count_exact_when_a_task_awaits_while_it_holds_the_lock() {
    // Read, await, write back: without the lock held across the await, updates would be lost.
    let src = r#"async fn pause() Task<int> { return 1 }

async fn add_many(m: AsyncMutex<int>, times: int) Task<int> {
    for i in 0 .. times {
        using let g = await m.lock() {
            let v = *g
            let gap = await pause();
            *g = v + gap
        }
    }
    return times
}

fn main() void {
    let m = AsyncMutex.new(0)
    let a = Task.spawn(add_many(m, 50))
    let b = Task.spawn(add_many(m, 50))
    let c = Task.spawn(add_many(m, 50))
    let d = Task.spawn(add_many(m, 50))
    let total = a.join() + b.join() + c.join() + d.join()
    using let g = m.try_lock() {
        let v = *g
        println($"{total} {v}")
    }
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "200 200\n", "at {workers} workers");
    }
}

#[test]
fn a_try_lock_and_a_timed_await_of_an_async_mutex_give_up_while_it_is_held() {
    let src = r#"async fn probe(m: AsyncMutex<int>) Task<int> {
    using let g = m.try_lock() {
        return 1
    }
    return 0
}

async fn patient(m: AsyncMutex<int>) Task<int> {
    let began = Instant.now()
    using let g = await m.lock_timeout(Duration.millis(40)) {
        return 2
    }
    if began.elapsed() >= Duration.millis(40) {
        return 0
    }
    return 1
}

fn main() void {
    let m = AsyncMutex.new(0)
    using let g = m.try_lock() {
        let a = Task.spawn(probe(m)).join()
        let b = Task.spawn(patient(m)).join()
        println($"{a} {b}")
    }
    let c = Task.spawn(probe(m)).join()
    println($"{c}")
}
"#;
    assert_eq!(run(src, 1), "0 0\n1\n");
}

#[test]
fn an_awaited_timeout_takes_the_async_mutex_when_it_is_let_go_in_time() {
    let src = r#"async fn waiter(m: AsyncMutex<int>, s: Semaphore) Task<int> {
    s.acquire()
    using let g = await m.lock_timeout(Duration.secs(30)) {
        return *g
    }
    return -1
}

fn main() void {
    let m = AsyncMutex.new(0)
    let s = Semaphore.new(0)
    let t = Task.spawn(waiter(m, s))
    using let g = m.try_lock() {
        *g = 5
        s.release()
    }
    println($"{t.join()}")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "5\n", "at {workers} workers");
    }
}

#[test]
fn awaiting_the_lock_the_task_already_holds_is_an_error_and_not_a_hang_even_through_an_inline_task() {
    let src = r#"async fn twice(m: AsyncMutex<int>) Task<int> {
    using let g = await m.lock() {
        using let h = await m.lock() {
            return 1
        }
    }
    return 0
}

fn main() void {
    let m = AsyncMutex.new(0)
    let r = Task.spawn(twice(m)).join()
}
"#;
    let text = panic_text(src, 1);
    assert!(text.contains("this `AsyncMutex` is already locked by this task"), "{text}");

    let src = r#"async fn inner(m: AsyncMutex<int>) Task<int> {
    using let g = await m.lock() {
        return 1
    }
    return 0
}

async fn outer(m: AsyncMutex<int>) Task<int> {
    using let g = await m.lock() {
        return await inner(m)
    }
    return 0
}

fn main() void {
    let m = AsyncMutex.new(0)
    let r = Task.spawn(outer(m)).join()
}
"#;
    assert!(panic_text(src, 1).contains("already locked by this task"));
}

#[test]
fn an_async_mutex_prints_with_its_contents_and_the_interpreter_refuses_what_sema_would() {
    let src = r#"fn main() void {
    let m = AsyncMutex.new(7)
    println(m)
}
"#;
    assert_eq!(run(src, 1), "AsyncMutex(7)\n");

    let err = run_unchecked("fn main() void {\n    let m = AsyncMutex.new(0)\n    let t = Task.spawn(m.lock())\n}\n")
        .unwrap_err();
    assert!(err.contains("the lock task of an `AsyncMutex` cannot be spawned"), "{err}");
    let err = run_unchecked("async fn f(m: AsyncMutex<int>) Task<int> {\n    using let g = await m.lock(5) { }\n    return 0\n}\nfn main() void {\n    let m = AsyncMutex.new(0)\n    let r = Task.spawn(f(m)).join()\n}\n")
        .unwrap_err();
    assert!(err.contains("`lock` takes no arguments"), "{err}");
    let err = run_unchecked("async fn f(m: AsyncMutex<int>) Task<int> {\n    using let g = await m.lock_timeout(5) { }\n    return 0\n}\nfn main() void {\n    let m = AsyncMutex.new(0)\n    let r = Task.spawn(f(m)).join()\n}\n")
        .unwrap_err();
    assert!(err.contains("`lock_timeout` takes a Duration, got int"), "{err}");
    let err = run_unchecked("async fn f(m: AsyncMutex<int>) Task<int> {\n    using let g = await m.lock_timeout() { }\n    return 0\n}\nfn main() void {\n    let m = AsyncMutex.new(0)\n    let r = Task.spawn(f(m)).join()\n}\n")
        .unwrap_err();
    assert!(err.contains("`lock_timeout` takes one argument, the Duration to wait"), "{err}");
}
