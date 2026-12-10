//! `Condvar`, `Semaphore` and `Barrier` (docs/ASYNC_SYNC_DESIGN.md, AS5d).
//!
//! A `Condvar` lets a task that holds a `Mutex` guard wait until another task says the data has
//! changed: `cv.wait(g)` lets the mutex go, waits, takes it again and refreshes the guard, and
//! `cv.notify_one()` and `cv.notify_all()` release waiters. A `Semaphore` counts permits: `acquire()`
//! takes one and waits while there is none, `release()` gives one back. A `Barrier` made for `n` tasks
//! holds each one at `wait()` until `n` have arrived, gives `true` to the last, and is ready for the
//! next round. The `.ubl` fixtures show whole programs accepted, run or rejected. These tests pin what
//! a fixture cannot see: the exact wording of the run-time refusals, what a guard shows after a wait,
//! that a barrier is reusable, that a semaphore never lets more tasks in than it has permits, and that
//! every rejection reuses a code that already exists.
//!
//! A task that waits holds its worker while it waits, so a program in which more tasks wait for each
//! other than there are workers cannot finish. The programs here that have tasks waiting on each
//! other run with enough workers for all of them.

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
fn the_three_are_made_and_every_method_is_typed() {
    let src = r#"fn main() void {
    let cv: Condvar = Condvar.new()
    let s: Semaphore = Semaphore.new(2)
    let b: Barrier = Barrier.new(3)
    let m = Mutex.new(0)
    cv.notify_one()
    cv.notify_all()
    using let g = m.lock() {
        cv.wait(g)
    }
    s.acquire()
    s.release()
    let got: bool = s.try_acquire()
    let left: int = s.available()
    let leader: bool = b.wait()
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn they_can_be_made_in_every_tier() {
    for tier in ["high", "mid", "low"] {
        let src = format!(
            "@tier({tier})\nfn make() Condvar {{\n    return Condvar.new()\n}}\n\n@tier({tier})\nfn make_s() Semaphore {{\n    return Semaphore.new(1)\n}}\n\n@tier({tier})\nfn make_b() Barrier {{\n    return Barrier.new(2)\n}}\n\nfn main() void {{\n}}\n"
        );
        assert!(is_clean(&src), "tier {tier}: {:?}", codes(&src).1);
    }
}

#[test]
fn a_condvar_waits_with_a_mutex_guard_and_with_no_other_value() {
    let src = r#"fn main() void {
    let cv = Condvar.new()
    let rw = RwLock.new(1)
    cv.wait(5)
    using let w = rw.write() {
        cv.wait(w)
    }
    using let r = rw.read() {
        cv.wait(r)
    }
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-101", "TYPE-101", "TYPE-101"]));
    let found: Vec<String> = messages(src);
    assert!(found[0].starts_with("type mismatch: expected `MutexGuard<"), "{}", found[0]);
    assert!(found[0].ends_with("found `int`"), "{}", found[0]);
    assert!(found[1].ends_with("found `RwLockWriteGuard<int>`") || found[1].contains("RwLockWriteGuard"), "{}", found[1]);
    assert!(found[2].contains("RwLockReadGuard"), "{}", found[2]);
}

#[test]
fn the_calls_report_what_does_not_fit() {
    let src = r#"fn main() void {
    let cv = Condvar.new()
    let s = Semaphore.new(1)
    let b = Barrier.new(2)
    cv.wait()
    cv.notify_one(1)
    cv.notify_all(1)
    cv.nope()
    s.acquire(1)
    s.release(1)
    s.try_acquire(1)
    s.available(1)
    s.nope()
    b.wait(1)
    b.nope()
    Condvar.new(1)
    Semaphore.new()
    Semaphore.new(1, 2)
    Barrier.new()
    Barrier.new(1, 2)
}
"#;
    assert_eq!(
        codes(src),
        (
            Stage::Sema,
            vec![
                "TYPE-102", "TYPE-102", "TYPE-102", "TYPE-104",
                "TYPE-102", "TYPE-102", "TYPE-102", "TYPE-102", "TYPE-104",
                "TYPE-102", "TYPE-104",
                "TYPE-102", "TYPE-102", "TYPE-102", "TYPE-102", "TYPE-102",
            ]
        )
    );
    let found = messages(src);
    assert_eq!(found[3], "type `Condvar` has no method `nope`");
    assert_eq!(found[8], "type `Semaphore` has no method `nope`");
    assert_eq!(found[10], "type `Barrier` has no method `nope`");
}

#[test]
fn a_count_has_to_be_an_int_and_the_results_have_their_types() {
    let src = r#"fn main() void {
    let s = Semaphore.new("two")
    let b = Barrier.new(true)
    let n: int = Barrier.new(1).wait()
    let t: bool = Semaphore.new(1).available()
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-101", "TYPE-101", "TYPE-101", "TYPE-101"]));
    let found = messages(src);
    assert_eq!(found[0], "type mismatch: expected `int`, found `string`");
    assert_eq!(found[1], "type mismatch: expected `int`, found `bool`");
    assert_eq!(found[2], "type mismatch: expected `int`, found `bool`");
    assert_eq!(found[3], "type mismatch: expected `bool`, found `int`");
}

#[test]
fn none_of_the_three_takes_a_type_argument() {
    let src = r#"fn a(x: Condvar<int>) void {
}

fn b(x: Semaphore<int>) void {
}

fn c(x: Barrier<int, int>) void {
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-108", "TYPE-108", "TYPE-108"]));
    let found = messages(src);
    assert_eq!(found[0], "`Condvar` expects 0 type argument(s), found 1");
    assert_eq!(found[1], "`Semaphore` expects 0 type argument(s), found 1");
    assert_eq!(found[2], "`Barrier` expects 0 type argument(s), found 2");
}

#[test]
fn they_are_send_with_no_condition_so_they_go_into_structs_tasks_channels_and_locks() {
    let src = r#"struct Hub {
    cv: Condvar,
    gate: Semaphore,
    bar: Barrier,
}

impl Send for Hub {
}

async fn use_hub(h: Hub, cv: Condvar, s: Semaphore, b: Barrier) Task<int> {
    h.gate.release()
    cv.notify_all()
    s.release()
    return 1
}

fn main() void {
    let hub = Hub { cv = Condvar.new(), gate = Semaphore.new(1), bar = Barrier.new(1) }
    let t = Task.spawn(use_hub(hub, Condvar.new(), Semaphore.new(1), Barrier.new(1)))
    let c: Channel<Condvar> = Channel.new()
    c.send(Condvar.new())
    let m = Mutex.new(Semaphore.new(1))
    let sh = SyncShared.new(Barrier.new(2))
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_guard_is_still_usable_after_a_wait_and_a_wait_is_allowed_in_a_task() {
    let src = r#"async fn waiter(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        while *g == 0 {
            cv.wait(g)
        }
        *g += 1;
        return *g
    }
    return 0
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_helper_can_take_the_guard_and_wait_with_it() {
    let src = r#"fn wait_until_set(cv: Condvar, g: MutexGuard<int>) void {
    while *g == 0 {
        cv.wait(g)
    }
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn every_rejection_uses_a_code_that_already_existed() {
    // AS5d adds no diagnostic: a mismatch, an argument count, a missing method and a type
    // argument count are the four things that can be wrong, and each has its code.
    let src = r#"fn main() void {
    let cv = Condvar.new()
    cv.wait(1)
    cv.nope()
    cv.notify_one(1)
    let x: Barrier<int> = Barrier.new(1)
}
"#;
    let (stage, found) = codes(src);
    assert_eq!(stage, Stage::Sema);
    for code in found {
        assert!(["TYPE-101", "TYPE-102", "TYPE-104", "TYPE-108"].contains(&code), "{code}");
    }
}

// ── Running: Semaphore ──────────────────────────────────────────────────────

#[test]
fn a_semaphore_counts_its_permits() {
    let src = r#"fn main() void {
    let s = Semaphore.new(2)
    println(s.available())
    s.acquire()
    println(s.available())
    println(s.try_acquire())
    println(s.try_acquire())
    println(s.available())
    s.release()
    s.release()
    s.release()
    println(s.available())
}
"#;
    assert_eq!(run(src, 1), "2\n1\ntrue\nfalse\n0\n3\n");
}

#[test]
fn a_semaphore_may_start_with_no_permits_and_a_release_can_pass_the_start() {
    let src = r#"fn main() void {
    let s = Semaphore.new(0)
    println(s.try_acquire())
    s.release()
    println(s.available())
    println(s.try_acquire())
    println(s.available())
}
"#;
    assert_eq!(run(src, 1), "false\n1\ntrue\n0\n");
}

#[test]
fn an_acquire_waits_for_a_release_from_another_task() {
    let src = r#"async fn giver(s: Semaphore, flag: Atomic<int>) Task<int> {
    flag.store(7)
    s.release()
    return 1
}

fn main() void {
    let s = Semaphore.new(0)
    let flag = Atomic.new(0)
    let t = Task.spawn(giver(s, flag))
    s.acquire()
    println(flag.load())
    println(t.join())
    println(s.available())
}
"#;
    assert_eq!(run(src, 2), "7\n1\n0\n");
    assert_eq!(run(src, 1), "7\n1\n0\n");
}

#[test]
fn a_semaphore_never_lets_more_tasks_in_than_it_has_permits() {
    let src = r#"async fn worker(s: Semaphore, inside: Atomic<int>, most: Atomic<int>) Task<int> {
    let mut i = 0
    while i < 30 {
        s.acquire()
        let now = inside.fetch_add(1) + 1
        most.fetch_max(now)
        inside.fetch_sub(1)
        s.release()
        i += 1
    }
    return 1
}

fn main() void {
    let s = Semaphore.new(2)
    let inside = Atomic.new(0)
    let most = Atomic.new(0)
    let a = Task.spawn(worker(s, inside, most))
    let b = Task.spawn(worker(s, inside, most))
    let c = Task.spawn(worker(s, inside, most))
    let d = Task.spawn(worker(s, inside, most))
    println(a.join() + b.join() + c.join() + d.join())
    println(most.load() <= 2)
    println(s.available())
}
"#;
    assert_eq!(run(src, 4), "4\ntrue\n2\n");
    assert_eq!(run(src, 1), "4\ntrue\n2\n");
}

#[test]
fn a_semaphore_handle_is_shared_when_it_is_copied() {
    let src = r#"fn main() void {
    let a = Semaphore.new(1)
    let b = a
    b.acquire()
    println(a.available())
    println(a == b)
    println(a == Semaphore.new(1))
}
"#;
    assert_eq!(run(src, 1), "0\ntrue\nfalse\n");
}

#[test]
fn a_semaphore_with_a_count_below_zero_is_a_run_time_panic() {
    let src = r#"fn main() void {
    let s = Semaphore.new(-3)
    println(s)
}
"#;
    assert!(panic_text(src, 1).contains("`Semaphore.new` takes a count of at least 0, got -3"));
}

// ── Running: Barrier ────────────────────────────────────────────────────────

#[test]
fn a_barrier_for_one_task_never_waits_and_always_leads() {
    let src = r#"fn main() void {
    let b = Barrier.new(1)
    println(b.wait())
    println(b.wait())
}
"#;
    assert_eq!(run(src, 1), "true\ntrue\n");
}

#[test]
fn a_barrier_gives_true_to_one_task_per_round_and_is_reusable() {
    let src = r#"async fn part(b: Barrier, rounds: int) Task<int> {
    let mut led = 0
    for r in 0 .. rounds {
        if b.wait() {
            led += 1
        }
    }
    return led
}

fn main() void {
    let b = Barrier.new(3)
    let t1 = Task.spawn(part(b, 6))
    let t2 = Task.spawn(part(b, 6))
    let t3 = Task.spawn(part(b, 6))
    println(t1.join() + t2.join() + t3.join())
    println(b)
}
"#;
    assert_eq!(run(src, 3), "6\nBarrier(0 of 3 waiting)\n");
    assert_eq!(run(src, 4), "6\nBarrier(0 of 3 waiting)\n");
}

#[test]
fn a_barrier_keeps_the_phases_of_a_lock_step_apart() {
    let src = r#"async fn part(b: Barrier, total: Atomic<int>, bad: Atomic<int>, rounds: int) Task<int> {
    let mut r = 1
    while r <= rounds {
        total.fetch_add(1)
        b.wait()
        if total.load() != r * 3 {
            bad.fetch_add(1)
        }
        b.wait()
        r += 1
    }
    return 0
}

fn main() void {
    let b = Barrier.new(3)
    let total = Atomic.new(0)
    let bad = Atomic.new(0)
    let t1 = Task.spawn(part(b, total, bad, 15))
    let t2 = Task.spawn(part(b, total, bad, 15))
    let t3 = Task.spawn(part(b, total, bad, 15))
    t1.join()
    t2.join()
    t3.join()
    println(total.load())
    println(bad.load())
}
"#;
    assert_eq!(run(src, 3), "45\n0\n");
}

#[test]
fn a_barrier_for_fewer_than_one_task_is_a_run_time_panic() {
    for n in ["0", "-1"] {
        let src = format!("fn main() void {{\n    let b = Barrier.new({n})\n    println(b)\n}}\n");
        let text = panic_text(&src, 1);
        assert!(text.contains(&format!("`Barrier.new` takes a count of at least 1, got {n}")), "{text}");
    }
}

// ── Running: Condvar ────────────────────────────────────────────────────────

#[test]
fn a_waiting_task_is_released_by_a_notification_and_sees_what_was_put_in() {
    let src = r#"async fn waiter(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        while *g == 0 {
            cv.wait(g)
        }
        return *g
    }
    return -1
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let t = Task.spawn(waiter(m, cv))
    using let g = m.lock() {
        *g = 42
    }
    cv.notify_one()
    println(t.join())
    println(cv)
}
"#;
    assert_eq!(run(src, 2), "42\nCondvar(0 waiting)\n");
    assert_eq!(run(src, 1), "42\nCondvar(0 waiting)\n");
}

#[test]
fn a_guard_shows_the_contents_the_other_task_left_and_so_does_every_handle_to_it() {
    let src = r#"struct Slot {
    ready: int,
    note: string,
}

impl Send for Slot {
}

async fn publisher(m: Mutex<Slot>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        g.ready = 1
        g.note = "set by the task"
    }
    cv.notify_all()
    return 1
}

fn wait_ready(cv: Condvar, g: MutexGuard<Slot>) void {
    while g.ready == 0 {
        cv.wait(g)
    }
}

fn main() void {
    let m = Mutex.new(Slot { ready = 0, note = "start" })
    let cv = Condvar.new()
    using let g = m.lock() {
        let alias = g
        let t = Task.spawn(publisher(m, cv))
        wait_ready(cv, g)
        println(g.note)
        println(alias.note)
        println(alias.ready)
    }
}
"#;
    assert_eq!(run(src, 2), "set by the task\nset by the task\n1\n");
}

#[test]
fn what_a_task_changed_before_it_waited_is_in_the_lock_for_the_others() {
    let src = r#"async fn waiter(m: Mutex<int>, cv: Condvar, seen: Atomic<int>) Task<int> {
    using let g = m.lock() {
        *g = 5;
        seen.store(1)
        cv.wait(g)
        return *g
    }
    return -1
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let seen = Atomic.new(0)
    let t = Task.spawn(waiter(m, cv, seen))
    while seen.load() == 0 {
    }
    using let g = m.lock() {
        println(*g);
        *g = 9
    }
    cv.notify_one()
    println(t.join())
}
"#;
    assert_eq!(run(src, 2), "5\n9\n");
}

#[test]
fn notify_one_wakes_one_waiter_and_notify_all_wakes_every_one() {
    let src = r#"async fn taker(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        while *g == 0 {
            cv.wait(g)
        }
        *g -= 1
        return 1
    }
    return 0
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let a = Task.spawn(taker(m, cv))
    let b = Task.spawn(taker(m, cv))
    using let g = m.lock() {
        *g += 1
    }
    cv.notify_one()
    using let h = m.lock() {
        *h += 1
    }
    cv.notify_one()
    println(a.join() + b.join())

    let c = Task.spawn(taker(m, cv))
    let d = Task.spawn(taker(m, cv))
    using let k = m.lock() {
        *k = 2
    }
    cv.notify_all()
    println(c.join() + d.join())
    using let z = m.lock() {
        println(*z)
    }
}
"#;
    assert_eq!(run(src, 4), "2\n2\n0\n");
    assert_eq!(run(src, 2), "2\n2\n0\n");
}

#[test]
fn notify_one_leaves_the_other_waiter_waiting_and_notify_all_leaves_none() {
    // Both tasks count themselves under the mutex before they wait, so once main sees 2 under the
    // mutex both have taken their ticket and let the mutex go. The print counts tickets, not threads,
    // so it is the same however the threads are scheduled. Two tasks that wait on one another need
    // two workers.
    let src = r#"async fn sleeper(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        *g += 1;
        cv.wait(g)
    }
    return 1
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let a = Task.spawn(sleeper(m, cv))
    let b = Task.spawn(sleeper(m, cv))
    let mut both = false
    while !both {
        using let g = m.lock() {
            if *g == 2 {
                both = true
                cv.notify_one()
                println(cv)
            }
        }
    }
    cv.notify_all()
    println(cv)
    println(a.join() + b.join())
}
"#;
    assert_eq!(run(src, 2), "Condvar(1 waiting)\nCondvar(0 waiting)\n2\n");
    assert_eq!(run(src, 4), "Condvar(1 waiting)\nCondvar(0 waiting)\n2\n");
}

#[test]
fn a_notification_nobody_waits_for_is_lost_and_costs_nothing() {
    let src = r#"fn main() void {
    let cv = Condvar.new()
    cv.notify_one()
    cv.notify_all()
    cv.notify_one()
    println(cv)
}
"#;
    assert_eq!(run(src, 1), "Condvar(0 waiting)\n");
}

#[test]
fn the_mutex_is_free_while_a_task_waits() {
    let src = r#"async fn waiter(m: Mutex<int>, cv: Condvar, ready: Atomic<int>) Task<int> {
    using let g = m.lock() {
        ready.store(1)
        cv.wait(g)
        return *g
    }
    return -1
}

fn main() void {
    let m = Mutex.new(1)
    let cv = Condvar.new()
    let ready = Atomic.new(0)
    let t = Task.spawn(waiter(m, cv, ready))
    while ready.load() == 0 {
    }
    // Taking the lock here would wait for ever if the waiting task still held it.
    using let g = m.lock() {
        *g = 3
    }
    cv.notify_all()
    println(t.join())
}
"#;
    assert_eq!(run(src, 2), "3\n");
}

#[test]
fn the_three_print_with_their_state() {
    let src = r#"fn main() void {
    println(Condvar.new())
    println(Semaphore.new(4))
    println(Barrier.new(5))
}
"#;
    assert_eq!(run(src, 1), "Condvar(0 waiting)\nSemaphore(4 available)\nBarrier(0 of 5 waiting)\n");
}

#[test]
fn a_producer_and_a_consumer_pass_values_through_a_mutex_and_a_condvar() {
    let src = r#"async fn producer(m: Mutex<List<int>>, cv: Condvar) Task<int> {
    for i in 1 ..= 5 {
        using let g = m.lock() {
            g.push(i)
        }
        cv.notify_one()
    }
    return 5
}

async fn consumer(m: Mutex<List<int>>, cv: Condvar) Task<int> {
    let mut sum = 0
    let mut taken = 0
    while taken < 5 {
        using let g = m.lock() {
            while g.len() == 0 {
                cv.wait(g)
            }
            let v = g.pop()
            sum += v
            taken += 1
        }
    }
    return sum
}

fn main() void {
    let m = Mutex.new(List.new())
    let cv = Condvar.new()
    let c = Task.spawn(consumer(m, cv))
    let p = Task.spawn(producer(m, cv))
    println(p.join())
    println(c.join())
}
"#;
    assert_eq!(run(src, 2), "5\n15\n");
}

// ── What sema does not see ──────────────────────────────────────────────────

#[test]
fn the_interpreter_refuses_a_wait_with_something_that_is_not_a_mutex_guard() {
    let int = r#"fn main() void {
    let cv = Condvar.new()
    cv.wait(5)
}
"#;
    let err = run_unchecked(int).expect_err("refused");
    assert!(err.contains("`wait` takes a `MutexGuard`, got"), "{err}");

    let write = r#"fn main() void {
    let cv = Condvar.new()
    let rw = RwLock.new(1)
    using let w = rw.write() {
        cv.wait(w)
    }
}
"#;
    let err = run_unchecked(write).expect_err("refused");
    assert!(err.contains("a `Condvar` waits with a `MutexGuard`, got a `RwLockWriteGuard`"), "{err}");

    let read = r#"fn main() void {
    let cv = Condvar.new()
    let rw = RwLock.new(1)
    using let r = rw.read() {
        cv.wait(r)
    }
}
"#;
    let err = run_unchecked(read).expect_err("refused");
    assert!(err.contains("a `Condvar` waits with a `MutexGuard`, got a `RwLockReadGuard`"), "{err}");
}

#[test]
fn the_interpreter_refuses_the_wrong_argument_counts_and_methods() {
    for (body, want) in [
        ("let cv = Condvar.new()\n    cv.wait()", "`wait` takes 1 argument"),
        ("let cv = Condvar.new()\n    cv.notify_one(1)", "`notify_one` takes 0 arguments"),
        ("let cv = Condvar.new()\n    cv.nope()", "no method 'nope' on Condvar"),
        ("let s = Semaphore.new(1)\n    s.acquire(1)", "`acquire` takes 0 arguments"),
        ("let s = Semaphore.new(1)\n    s.nope()", "no method 'nope' on Semaphore"),
        ("let b = Barrier.new(1)\n    b.wait(1)", "`wait` takes 0 arguments"),
        ("let b = Barrier.new(1)\n    b.nope()", "no method 'nope' on Barrier"),
        ("let cv = Condvar.new(1)", "`Condvar.new` takes no arguments"),
        ("let s = Semaphore.new()", "`Semaphore.new` takes one argument, the count"),
        ("let s = Semaphore.new(\"x\")", "`Semaphore.new` takes an int count"),
        ("let b = Barrier.new(true)", "`Barrier.new` takes an int count"),
    ] {
        let src = format!("fn main() void {{\n    {body}\n}}\n");
        let err = run_unchecked(&src).expect_err("refused");
        assert!(err.contains(want), "{body}: {err}");
    }
}
