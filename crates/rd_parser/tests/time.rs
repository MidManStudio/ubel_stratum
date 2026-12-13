//! `Duration`, `Instant` and the timed waits (docs/ASYNC_SYNC_DESIGN.md, AS5e).
//!
//! A `Duration` is a length of time and an `Instant` a point on a monotonic clock, both plain values
//! that are copied, sent to tasks and compared like an `int`. A `Duration` is unsigned: a result below
//! zero is a run-time panic. The timed waits take a `Duration`: `s.acquire_timeout(d)` gives `true`
//! when a permit was taken, `cv.wait_timeout(g, d)` gives `true` when it was notified and `false` when
//! the time ran out (the guard is refreshed either way), and `c.recv_timeout(d)` gives the value, or
//! `null` when the time ran out or the channel is closed and empty. These tests pin what a fixture
//! cannot see: the exact wording of the panics and refusals, that a timed-out waiter leaves the queue so
//! it cannot swallow a later notification, and that every rejection reuses a code that already existed.
//! A wait is asserted to last at least as long as asked. A wait that has to end at a release, a send or a
//! notification is asserted to end in seconds, against a deadline of a minute, so that one that only ends
//! at its deadline cannot pass; no wait is asserted against its own short time from above.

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
fn the_two_types_are_made_and_every_call_is_typed() {
    let src = r#"fn main() void {
    let a: Duration = Duration.secs(1)
    let b: Duration = Duration.millis(2)
    let c = Duration.micros(3)
    let d = Duration.nanos(4)
    let z = Duration.zero()
    let now: Instant = Instant.now()
    let sum: Duration = a + b
    let diff: Duration = a - b
    let twice: Duration = a * 2
    let half: Duration = a / 2
    let later: Instant = now + a
    let earlier: Instant = later - b
    let between: Duration = later - now
    let s: int = a.as_secs()
    let ms: int = a.as_millis()
    let us: int = a.as_micros()
    let ns: int = a.as_nanos()
    let f: double = a.as_secs_double()
    let zero: bool = z.is_zero()
    let since: Duration = now.elapsed()
    let less: bool = a < b
    let same: bool = a == b
    let ahead: bool = later >= now
    let mut total = Duration.zero()
    total += a
    total -= b
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn they_can_be_used_in_every_tier() {
    for tier in ["high", "mid", "low"] {
        let src = format!(
            "@tier({tier})\nfn make() Duration {{\n    return Duration.millis(5)\n}}\n\n@tier({tier})\nfn when() Instant {{\n    return Instant.now()\n}}\n\nfn main() void {{\n}}\n"
        );
        assert!(is_clean(&src), "tier {tier}: {:?}", codes(&src).1);
    }
}

#[test]
fn an_operator_that_does_not_fit_is_a_type_error() {
    let src = r#"fn main() void {
    let d = Duration.secs(1)
    let i = Instant.now()
    let a = d + 5
    let b = d * d
    let c = i + i
    let e = i * 2
    let f = i / d
    let g = 5 + d
    let h = d % d
    let j = d & d
    let k = d < i
}
"#;
    assert_eq!(
        codes(src),
        (
            Stage::Sema,
            vec!["TYPE-101", "TYPE-101", "TYPE-139", "TYPE-139", "TYPE-139", "TYPE-101", "TYPE-139", "TYPE-139", "TYPE-101"]
        )
    );
    let found = messages(src);
    assert_eq!(found[0], "type mismatch: expected `Duration`, found `int`");
    assert_eq!(found[1], "type mismatch: expected `int`, found `Duration`");
    assert_eq!(found[2], "operator `+` is not defined for `Instant`");
    assert_eq!(found[3], "operator `*` is not defined for `Instant`");
    assert_eq!(found[4], "operator `/` is not defined for `Instant`");
    assert_eq!(found[5], "type mismatch: expected `int`, found `Duration`");
    assert_eq!(found[6], "operator `%` is not defined for `Duration`");
    assert_eq!(found[7], "operator `&` is not defined for `Duration`");
    assert_eq!(found[8], "type mismatch: expected `Duration`, found `Instant`");
}

#[test]
fn constructors_methods_and_annotations_are_checked() {
    let src = r#"fn a(x: Duration<int>) void {
}

fn main() void {
    let d = Duration.secs(1)
    let i = Instant.now()
    let p = Duration.secs("a")
    let q = Duration.nope(1)
    let r = Duration.secs()
    let s = Instant.now(1)
    let t = d.nope()
    let u = i.elapsed(1)
    let v = Instant.nope()
    let w = d.as_millis(1)
    let n: int = d
    let m: Duration = 5
}
"#;
    assert_eq!(
        codes(src),
        (
            Stage::Sema,
            vec!["TYPE-108", "TYPE-101", "TYPE-104", "TYPE-102", "TYPE-102", "TYPE-104", "TYPE-102", "TYPE-104", "TYPE-102", "TYPE-101", "TYPE-101"]
        )
    );
    let found = messages(src);
    assert_eq!(found[0], "`Duration` expects 0 type argument(s), found 1");
    assert_eq!(found[2], "type `Duration` has no method `nope`");
    assert_eq!(found[5], "type `Duration` has no method `nope`");
    assert_eq!(found[7], "type `Instant` has no method `nope`");
}

#[test]
fn they_are_copied_sent_and_kept_like_an_int() {
    let src = r#"struct Timer {
    started: Instant,
    limit: Duration,
}

impl Send for Timer {
}

async fn work(d: Duration, i: Instant, t: Timer) Task<int> {
    return d.as_millis() + t.limit.as_millis()
}

fn main() void {
    let d = Duration.millis(5)
    let copy = d
    let again = d + copy
    let t = Timer { started = Instant.now(), limit = d }
    let task = Task.spawn(work(d, Instant.now(), t))
    let c: Channel<Duration> = Channel.new()
    c.send(d)
    let m = Mutex.new(d)
    let list = [d, copy, again]
    let a = Atomic.new(1)
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn the_timed_waits_are_typed_and_take_a_duration() {
    let src = r#"fn main() void {
    let s = Semaphore.new(1)
    let c: Channel<int> = Channel.new()
    let cv = Condvar.new()
    let m = Mutex.new(0)
    let got: bool = s.acquire_timeout(Duration.millis(5))
    let v: int? = c.recv_timeout(Duration.millis(5))
    using let g = m.lock() {
        let notified: bool = cv.wait_timeout(g, Duration.millis(5))
    }
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));

    let bad = r#"fn main() void {
    let s = Semaphore.new(1)
    let c: Channel<int> = Channel.new()
    let cv = Condvar.new()
    let m = Mutex.new(0)
    let rw = RwLock.new(0)
    s.acquire_timeout(5)
    s.acquire_timeout()
    c.recv_timeout("x")
    c.recv_timeout()
    using let g = m.lock() {
        cv.wait_timeout(g, 5)
        cv.wait_timeout(g)
        cv.wait_timeout(5, Duration.secs(1))
    }
    using let w = rw.write() {
        cv.wait_timeout(w, Duration.secs(1))
    }
    let n: int = s.acquire_timeout(Duration.secs(1))
}
"#;
    assert_eq!(
        codes(bad),
        (
            Stage::Sema,
            vec!["TYPE-101", "TYPE-102", "TYPE-101", "TYPE-102", "TYPE-101", "TYPE-102", "TYPE-101", "TYPE-101", "TYPE-101"]
        )
    );
}

#[test]
fn every_rejection_uses_a_code_that_already_existed() {
    // AS5e adds no diagnostic: a mismatch, an argument count, a missing method, an operator that a
    // type does not have and a type argument count are the five things that can be wrong.
    let src = r#"fn main() void {
    let d = Duration.secs(1)
    let a = d + 1
    let b = d % d
    let c = d.nope()
    let e = d.as_secs(1)
    let f: Instant<int> = Instant.now()
}
"#;
    let (stage, found) = codes(src);
    assert_eq!(stage, Stage::Sema);
    for code in found {
        assert!(["TYPE-101", "TYPE-102", "TYPE-104", "TYPE-108", "TYPE-139"].contains(&code), "{code}");
    }
}

#[test]
fn the_two_types_come_from_std_time_and_nowhere_else() {
    let src = "summon std.time.Duration\nsummon std.time.Instant\n\nfn main() void {\n    let d = Duration.secs(1)\n    let i = Instant.now()\n    println(d)\n}\n";
    assert!(is_clean(src), "{:?}", codes(src));
    for bad in [
        "summon std.sync.Duration\nfn main() void { }\n",
        "summon std.time.Nope\nfn main() void { }\n",
        "summon std.time.Barrier\nfn main() void { }\n",
    ] {
        assert_eq!(codes(bad), (Stage::Sema, vec!["NAME-003"]), "{bad}");
    }
}

// ── Running: Duration and Instant ───────────────────────────────────────────

#[test]
fn a_duration_prints_adds_scales_and_compares() {
    let src = r#"fn main() void {
    let a = Duration.millis(1500)
    let b = Duration.secs(2)
    println(a)
    println(b)
    println(a + b)
    println(b - a)
    println(a * 3)
    println(b / 4)
    println(a < b)
    println(a >= b)
    println(a == Duration.millis(1500))
    println(a != b)
    println(a < a)
    println(a <= a)
    println(a > a)
    println(a >= a)
    println(a <= b)
    println(b > a)
    println(Duration.micros(1500))
    println(Duration.nanos(7))
    println(Duration.zero())
    let mut total = Duration.zero()
    total += Duration.millis(250)
    total += Duration.millis(250)
    println(total)
    total -= Duration.millis(100)
    println(total)
}
"#;
    assert_eq!(
        run(src, 1),
        "1.5s\n2s\n3.5s\n500ms\n4.5s\n500ms\ntrue\nfalse\ntrue\ntrue\nfalse\ntrue\nfalse\ntrue\ntrue\ntrue\n1.5ms\n7ns\n0ns\n500ms\n400ms\n"
    );
}

#[test]
fn an_instant_ahead_of_the_clock_has_nothing_elapsed() {
    let src = r#"fn main() void {
    let ahead = Instant.now() + Duration.secs(100)
    println(ahead.elapsed())
    println(ahead.elapsed().is_zero())
    let behind = Instant.now()
    println(behind.elapsed() >= Duration.zero())
}
"#;
    assert_eq!(run(src, 1), "0ns\ntrue\ntrue\n");
}

#[test]
fn a_list_of_durations_prints_each_in_its_own_unit() {
    let src = r#"fn main() void {
    let d = Duration.millis(5)
    let list = [d, Duration.secs(1), Duration.zero()]
    println(list)
    println($"{d} and {d:?}")
    println($"{list:?}")
    let text = $"{Instant.now():?}"
    println(text.starts_with("Instant(+"))
}
"#;
    assert_eq!(run(src, 1), "[5ms, 1s, 0ns]\n5ms and 5ms\n[5ms, 1s, 0ns]\ntrue\n");
}

#[test]
fn a_duration_gives_its_whole_units_and_its_fraction() {
    let src = r#"fn main() void {
    let d = Duration.millis(2750)
    println(d.as_secs())
    println(d.as_millis())
    println(d.as_micros())
    println(d.as_nanos())
    println(d.as_secs_double())
    println(d.is_zero())
    println(Duration.zero().is_zero())
    println(Duration.secs(3).as_millis() == 3000)
}
"#;
    assert_eq!(run(src, 1), "2\n2750\n2750000\n2750000000\n2.75\nfalse\ntrue\ntrue\n");
}

#[test]
fn a_duration_is_a_value_that_is_copied() {
    let src = r#"struct Timer {
    started: Instant,
    limit: Duration,
}

fn limit_ms(t: Timer) int {
    return t.limit.as_millis()
}

fn main() void {
    let d = Duration.millis(40)
    let copy = d
    let t = Timer { started = Instant.now(), limit = d }
    println(copy == d)
    println(limit_ms(t))
    println(t.limit + copy)
    let list = [d, copy + d, Duration.zero()]
    println(list[1])
    println(list.len())
}
"#;
    assert_eq!(run(src, 1), "true\n40\n80ms\n80ms\n3\n");
}

#[test]
fn an_instant_only_goes_forward_and_can_be_moved_by_a_duration() {
    let src = r#"fn main() void {
    let start = Instant.now()
    let later = start + Duration.secs(1)
    println(later > start)
    println(later >= later)
    println(later - start)
    println(start == start)
    println(start != later)
    println(later - Duration.secs(1) == start)
    println(start.elapsed() < Duration.secs(60))
    let again = Instant.now()
    println(again >= start)
    println(again - start < Duration.secs(60))
}
"#;
    assert_eq!(run(src, 1), "true\ntrue\n1s\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n");
}

#[test]
fn an_instant_prints_as_time_since_the_start_and_a_duration_goes_to_a_task() {
    let src = r#"async fn work(d: Duration, i: Instant) Task<int> {
    let ok = i.elapsed() < Duration.secs(60)
    if ok {
        return d.as_millis() + 1
    }
    return 0
}

fn main() void {
    let c: Channel<Duration> = Channel.new()
    c.send(Duration.millis(5))
    println(c.recv())
    println(Task.spawn(work(Duration.millis(40), Instant.now())).join())
    let text = Instant.now() + Duration.secs(1)
    println(text > Instant.now())
}
"#;
    assert_eq!(run(src, 2), "5ms\n41\ntrue\n");
}

#[test]
fn the_panics_of_a_duration_say_what_was_wrong() {
    for (body, want) in [
        ("println(Duration.millis(1) - Duration.millis(2))", "a `Duration` cannot be below zero: 1ms - 2ms"),
        ("println(Duration.secs(-1))", "`Duration.secs` takes a count of at least 0, got -1"),
        ("println(Duration.millis(-5))", "`Duration.millis` takes a count of at least 0, got -5"),
        ("println(Duration.secs(1) / 0)", "a `Duration` cannot be divided by 0"),
        ("println(Duration.secs(1) / -2)", "a `Duration` cannot be divided by -2"),
        ("println(Duration.secs(1) * -1)", "a `Duration` cannot be multiplied by -1"),
        ("println(Duration.secs(9223372036854775807))", "is longer than a `Duration` can be"),
        ("println(Duration.secs(10000000000) + Duration.secs(10000000000))", "sum is longer than a `Duration` can be"),
        ("let i = Instant.now()\n    println(i - (i + Duration.secs(1)))", "an `Instant` minus a later `Instant` would be below zero"),
        ("println(Instant.now() - Duration.secs(1000000))", "an `Instant` minus a `Duration` is before the clock started"),
        ("println(Duration.zero().as_millis() - 1 < 0)", ""),
    ] {
        let src = format!("fn main() void {{\n    {body}\n}}\n");
        if want.is_empty() {
            run(&src, 1);
            continue;
        }
        let text = panic_text(&src, 1);
        assert!(text.contains(want), "{body}: {text}");
    }
}

#[test]
fn the_interpreter_refuses_the_wrong_calls_on_a_duration() {
    for (body, want) in [
        ("let d = Duration.secs(\"x\")", "`Duration.secs` takes an int count, got string"),
        ("let d = Duration.secs()", "`Duration.secs` takes 1 argument"),
        ("let d = Duration.zero(1)", "`Duration.zero` takes 0 arguments"),
        ("let d = Duration.nope(1)", "no function 'nope' on Duration"),
        ("let i = Instant.now(1)", "`Instant.now` takes 0 arguments"),
        ("let i = Instant.nope()", "no function 'nope' on Instant"),
        ("let d = Duration.secs(1)\n    let x = d.nope()", "no method 'nope' on Duration"),
        ("let d = Duration.secs(1)\n    let x = d.as_secs(1)", "`as_secs` takes 0 arguments"),
        ("let i = Instant.now()\n    let x = i.nope()", "no method 'nope' on Instant"),
        ("let d = Duration.secs(1)\n    let x = d + 1", "this operator is not defined for Duration and int"),
        ("let i = Instant.now()\n    let x = i + i", "this operator is not defined for Instant and Instant"),
    ] {
        let src = format!("fn main() void {{\n    {body}\n}}\n");
        let err = run_unchecked(&src).expect_err("refused");
        assert!(err.contains(want), "{body}: {err}");
    }
}

// ── Running: the timed waits ────────────────────────────────────────────────

#[test]
fn a_timed_acquire_gives_up_when_the_time_runs_out_and_takes_a_permit_that_is_there() {
    let src = r#"async fn giver(s: Semaphore) Task<int> {
    s.release()
    return 1
}

fn main() void {
    let s = Semaphore.new(0)
    let began = Instant.now()
    println(s.acquire_timeout(Duration.millis(40)))
    println(began.elapsed() >= Duration.millis(40))
    println(s.available())
    let t = Task.spawn(giver(s))
    println(s.acquire_timeout(Duration.secs(60)))
    t.join()
    s.release()
    println(s.acquire_timeout(Duration.zero()))
    println(s.acquire_timeout(Duration.zero()))
}
"#;
    let began = std::time::Instant::now();
    assert_eq!(run(src, 1), "false\ntrue\n0\ntrue\ntrue\nfalse\n");
    assert_eq!(run(src, 3), "false\ntrue\n0\ntrue\ntrue\nfalse\n");
    assert!(began.elapsed() < std::time::Duration::from_secs(30), "the 60 second wait ended at the release");
}

#[test]
fn a_timed_recv_gives_the_value_or_null_and_says_nothing_about_why() {
    let src = r#"fn main() void {
    let c: Channel<int> = Channel.new()
    let began = Instant.now()
    println(c.recv_timeout(Duration.millis(40)))
    println(began.elapsed() >= Duration.millis(40))
    println(c.is_closed())
    c.send(5)
    println(c.recv_timeout(Duration.zero()))
    println(c.recv_timeout(Duration.zero()))
    c.send(6)
    c.close()
    println(c.recv_timeout(Duration.secs(60)))
    println(c.recv_timeout(Duration.secs(60)))
    println(c.is_closed())
}
"#;
    assert_eq!(run(src, 1), "null\ntrue\nfalse\n5\nnull\n6\nnull\ntrue\n");
}

#[test]
fn a_timed_recv_gets_a_value_that_another_task_sends_in_time() {
    let src = r#"async fn sender(c: Channel<int>) Task<int> {
    c.send(11)
    return 1
}

fn main() void {
    let c: Channel<int> = Channel.new()
    let t = Task.spawn(sender(c))
    println(c.recv_timeout(Duration.secs(60)))
    t.join()
}
"#;
    let began = std::time::Instant::now();
    assert_eq!(run(src, 1), "11\n");
    assert_eq!(run(src, 2), "11\n");
    assert!(began.elapsed() < std::time::Duration::from_secs(30), "the 60 second wait ended at the send");
}

#[test]
fn a_timed_wait_that_runs_out_gives_false_and_the_guard_shows_the_contents_then() {
    let src = r#"fn main() void {
    let m = Mutex.new(1)
    let cv = Condvar.new()
    using let g = m.lock() {
        *g = 5;
        let began = Instant.now()
        let notified = cv.wait_timeout(g, Duration.millis(40))
        println(notified)
        println(began.elapsed() >= Duration.millis(40));
        println(*g)
        println(cv)
    }
    using let again = m.lock() {
        println(*again)
    }
}
"#;
    assert_eq!(run(src, 1), "false\ntrue\n5\nCondvar(0 waiting)\n5\n");
}

#[test]
fn a_timed_wait_that_is_notified_in_time_gives_true_and_refreshes_the_guard() {
    let src = r#"async fn waker(m: Mutex<int>, cv: Condvar) Task<int> {
    using let g = m.lock() {
        *g = 42
    }
    cv.notify_all()
    return 1
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let t = Task.spawn(waker(m, cv))
    using let g = m.lock() {
        let mut notified = false
        while *g == 0 {
            notified = cv.wait_timeout(g, Duration.secs(60))
        }
        println(*g)
    }
    println(t.join())
}
"#;
    let began = std::time::Instant::now();
    assert_eq!(run(src, 2), "42\n1\n");
    assert_eq!(run(src, 1), "42\n1\n");
    assert!(began.elapsed() < std::time::Duration::from_secs(30), "the 60 second wait ended at the notification");
}

#[test]
fn a_waiter_that_timed_out_does_not_swallow_the_next_notification() {
    // Task `early` waits for 30 ms and gives up. Then `late` waits (counted under the mutex, so main
    // can tell when it is queued), and one `notify_one` has to reach `late`, not the task that left.
    let src = r#"async fn early(m: Mutex<int>, cv: Condvar) Task<bool> {
    using let g = m.lock() {
        return cv.wait_timeout(g, Duration.millis(30))
    }
    return true
}

async fn late(m: Mutex<int>, cv: Condvar) Task<bool> {
    using let g = m.lock() {
        *g += 1;
        return cv.wait_timeout(g, Duration.secs(60))
    }
    return false
}

fn main() void {
    let m = Mutex.new(0)
    let cv = Condvar.new()
    let a = Task.spawn(early(m, cv))
    println(a.join())
    let b = Task.spawn(late(m, cv))
    let mut queued = false
    while !queued {
        using let g = m.lock() {
            if *g == 1 {
                queued = true
                println(cv)
                cv.notify_one()
                println(cv)
            }
        }
    }
    println(b.join())
}
"#;
    let began = std::time::Instant::now();
    assert_eq!(run(src, 2), "false\nCondvar(1 waiting)\nCondvar(0 waiting)\ntrue\n");
    assert_eq!(run(src, 4), "false\nCondvar(1 waiting)\nCondvar(0 waiting)\ntrue\n");
    assert!(began.elapsed() < std::time::Duration::from_secs(30), "the 60 second wait ended at the notification");
}

#[test]
fn the_interpreter_refuses_the_wrong_arguments_of_a_timed_wait() {
    for (body, want) in [
        ("let s = Semaphore.new(1)\n    s.acquire_timeout(5)", "`acquire_timeout` takes a Duration, got int"),
        ("let s = Semaphore.new(1)\n    s.acquire_timeout()", "`acquire_timeout` takes 1 argument"),
        ("let c: Channel<int> = Channel.new()\n    c.recv_timeout(\"x\")", "`recv_timeout` takes a Duration, got string"),
        ("let c: Channel<int> = Channel.new()\n    c.recv_timeout()", "`recv_timeout` takes 1 argument"),
        ("let cv = Condvar.new()\n    let m = Mutex.new(1)\n    using let g = m.lock() {\n        cv.wait_timeout(g, 5)\n    }", "`wait_timeout` takes a Duration, got int"),
        ("let cv = Condvar.new()\n    cv.wait_timeout(5, Duration.secs(1))", "`wait_timeout` takes a `MutexGuard`, got int"),
        ("let cv = Condvar.new()\n    cv.wait_timeout(Duration.secs(1))", "`wait_timeout` takes 2 arguments"),
        ("let cv = Condvar.new()\n    let rw = RwLock.new(1)\n    using let w = rw.write() {\n        cv.wait_timeout(w, Duration.secs(1))\n    }", "a `Condvar` waits with a `MutexGuard`, got a `RwLockWriteGuard`"),
    ] {
        let src = format!("fn main() void {{\n    {body}\n}}\n");
        let err = run_unchecked(&src).expect_err("refused");
        assert!(err.contains(want), "{body}: {err}");
    }
}
