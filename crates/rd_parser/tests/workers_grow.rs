//! A task that waits does not hold the program back (docs/ASYNC_SYNC_DESIGN.md, AS5f).
//!
//! A task that waits for a lock, a channel, a `Condvar`, a `Semaphore`, a `Barrier` or a running task
//! holds its worker thread while it waits. Before AS5f a program in which more tasks wait on one another
//! than there are workers could not finish. Now the pool starts an extra worker when a task on a worker
//! is about to wait and a task is queued, the way tokio's `block_in_place` hands the work of a worker to
//! a new thread, so the number of workers able to run stays the number that was asked for
//! (`UBEL_WORKERS`). Every program here would hang at one worker before, and finishes at every count
//! now. The numbers and the rules of the growing are in the unit tests of `interpreter/pool.rs`.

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

// ── Running ─────────────────────────────────────────────────────────────────

#[test]
fn three_tasks_at_a_barrier_of_three_finish_at_every_worker_count() {
    let src = r#"async fn party(b: Barrier, id: int) Task<int> {
    let leader = b.wait()
    return id
}

fn main() void {
    let b = Barrier.new(3)
    let t1 = Task.spawn(party(b, 1))
    let t2 = Task.spawn(party(b, 2))
    let t3 = Task.spawn(party(b, 3))
    let total = t1.join() + t2.join() + t3.join()
    println($"{total}")
}
"#;
    for workers in [1, 2, 3, 4] {
        assert_eq!(run(src, workers), "6\n", "at {workers} workers");
    }
}

#[test]
fn six_tasks_at_a_barrier_of_six_need_five_extra_workers_at_one() {
    let src = r#"async fn party(b: Barrier, id: int) Task<int> {
    let first = b.wait()
    let second = b.wait()
    return id
}

fn main() void {
    let b = Barrier.new(6)
    let a = Task.spawn(party(b, 1))
    let c = Task.spawn(party(b, 2))
    let d = Task.spawn(party(b, 3))
    let e = Task.spawn(party(b, 4))
    let f = Task.spawn(party(b, 5))
    let g = Task.spawn(party(b, 6))
    let total = a.join() + c.join() + d.join() + e.join() + f.join() + g.join()
    println($"{total}")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "21\n", "at {workers} workers");
    }
}

#[test]
fn a_chain_of_semaphores_in_the_wrong_order_needs_every_task_at_once() {
    // t0 waits for t1, t1 for t2, t2 for t3. The one that can go is the last one queued.
    let src = r#"async fn first(waits: Semaphore) Task<int> {
    waits.acquire()
    return 0
}

async fn middle(waits: Semaphore, next_one: Semaphore, id: int) Task<int> {
    waits.acquire()
    next_one.release()
    return id
}

async fn last(next_one: Semaphore) Task<int> {
    next_one.release()
    return 3
}

fn main() void {
    let s0 = Semaphore.new(0)
    let s1 = Semaphore.new(0)
    let s2 = Semaphore.new(0)
    let a = Task.spawn(first(s0))
    let b = Task.spawn(middle(s1, s0, 1))
    let c = Task.spawn(middle(s2, s1, 2))
    let d = Task.spawn(last(s2))
    let total = a.join() + b.join() + c.join() + d.join()
    println($"{total}")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "6\n", "at {workers} workers");
    }
}

#[test]
fn a_consumer_that_waits_on_a_channel_does_not_keep_the_producer_from_running() {
    let src = r#"async fn consumer(c: Channel<int>) Task<int> {
    let a = c.recv()
    let b = c.recv()
    if a == 10 and b == 20 {
        return 1
    }
    return 0
}

async fn producer(c: Channel<int>) Task<int> {
    c.send(10)
    c.send(20)
    return 2
}

fn main() void {
    let c: Channel<int> = Channel.new()
    let r = Task.spawn(consumer(c))
    let p = Task.spawn(producer(c))
    println($"{r.join()} {p.join()}")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "1 2\n", "at {workers} workers");
    }
}

#[test]
fn a_task_that_waits_on_a_condvar_does_not_keep_the_task_that_notifies_from_running() {
    let src = r#"async fn waiter(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        while *g == 0 {
            cv.wait(g)
        }
        return *g
    }
    return -1
}

async fn notifier(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        *g = 7
    }
    cv.notify_all()
    return 1
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let w = Task.spawn(waiter(m, cv))
    let s = Task.spawn(notifier(m, cv))
    println($"{w.join()} {s.join()}")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "7 1\n", "at {workers} workers");
    }
}

#[test]
fn a_task_that_holds_a_lock_while_it_waits_and_a_task_that_needs_the_lock_do_not_stop_the_one_that_releases() {
    let src = r#"async fn holder(m: Mutex<int>, s: Semaphore) Task<int> {
    using let g = m.lock() {
        *g = 1
        s.acquire()
    }
    return 1
}

async fn needs_the_lock(m: Mutex<int>) Task<int> {
    using let g = m.lock() {
        return 5
    }
    return 0
}

async fn releaser(s: Semaphore) Task<int> {
    s.release()
    return 10
}

fn main() void {
    let m = Mutex.new(0)
    let s = Semaphore.new(0)
    let a = Task.spawn(holder(m, s))
    let b = Task.spawn(needs_the_lock(m))
    let c = Task.spawn(releaser(s))
    println($"{a.join() + b.join() + c.join()}")
}
"#;
    for workers in [1, 2, 3] {
        assert_eq!(run(src, workers), "16\n", "at {workers} workers");
    }
}

#[test]
fn a_timed_wait_holds_a_worker_too_and_ends_at_the_release_and_not_at_its_time() {
    let src = r#"async fn waiter(s: Semaphore) Task<int> {
    if s.acquire_timeout(Duration.secs(30)) {
        return 1
    }
    return 0
}

async fn releaser(s: Semaphore) Task<int> {
    s.release()
    return 2
}

fn main() void {
    let s = Semaphore.new(0)
    let w = Task.spawn(waiter(s))
    let r = Task.spawn(releaser(s))
    println($"{w.join()} {r.join()}")
}
"#;
    let began = std::time::Instant::now();
    assert_eq!(run(src, 1), "1 2\n");
    assert!(began.elapsed() < std::time::Duration::from_secs(20), "the wait ended at the release, not at its 30 seconds");
}

#[test]
fn a_program_whose_tasks_never_wait_gives_the_same_result_at_every_worker_count() {
    let src = r#"async fn square(n: int) Task<int> {
    return n * n
}

fn main() void {
    let a = Task.spawn(square(3))
    let b = Task.spawn(square(4))
    let c = Task.spawn(square(5))
    println($"{a.join() + b.join() + c.join()}")
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "50\n", "at {workers} workers");
    }
}
