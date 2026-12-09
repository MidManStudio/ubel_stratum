//! `Channel<T>` (docs/ASYNC_SYNC_DESIGN.md, AS5c).
//!
//! A channel is a shared handle to a first-in first-out queue. `send` puts a copy of a value in and
//! gives `true`, or `false` when the channel is closed; `recv` takes the oldest value out, waiting
//! while the channel is empty, and gives `null` once the channel is closed and empty; `try_recv` is
//! `recv` that never waits; `close` ends the channel. `Channel.new()` holds any number of values and
//! `Channel.bounded(n)` at most `n`, so a `send` on a full one waits for room. The `.ubl` fixtures
//! show whole programs accepted, run or rejected. These tests pin what a fixture cannot see: the
//! order of the values, that nothing is lost or repeated between tasks, that a copy is a copy, what a
//! waiting task does when the channel is closed, and the wording of `TYPE-155`.
//!
//! A task that waits on a channel holds its worker while it waits, so a program in which more tasks
//! wait for each other than there are workers cannot finish. The programs here that have tasks
//! waiting on each other run with enough workers for all of them.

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
fn a_channel_is_made_and_every_method_is_typed() {
    let src = r#"fn main() void {
    let c: Channel<int> = Channel.new()
    let b = Channel.bounded(3)
    let sent: bool = c.send(1)
    let got: int? = c.recv()
    let maybe: int? = c.try_recv()
    c.close()
    let n: int = c.len()
    let done: bool = c.is_closed()
    let sent_text: bool = b.send("x")
    let text: string? = b.recv()
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn what_a_channel_carries_is_settled_by_the_type_written_or_the_first_send() {
    let src = r#"fn main() void {
    let c = Channel.new()
    c.send(1)
    c.send("x")
    let d: Channel<string> = Channel.new()
    d.send(1)
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-101", "TYPE-101"]));
    assert_eq!(messages(src)[0], "type mismatch: expected `int`, found `string`");
}

#[test]
fn the_calls_report_what_does_not_fit() {
    let src = r#"fn main() void {
    let c: Channel<int> = Channel.new()
    c.nope()
    c.send(1, 2)
    c.recv(1)
    c.close(1)
    c.len(1)
    Channel.new(5)
    Channel.bounded()
    Channel.bounded(1, 2)
    Channel.bounded("x")
    let n: string = c.len()
    let b: int = c.send(1)
    let z: int = c.close()
}
"#;
    let mut want = vec!["TYPE-104"];
    want.extend(vec!["TYPE-102"; 7]);
    want.extend(vec!["TYPE-101"; 4]);
    assert_eq!(codes(src), (Stage::Sema, want));
    assert_eq!(messages(src)[0], "type `Channel<int>` has no method `nope`");
}

#[test]
fn the_type_takes_exactly_one_argument() {
    let src = r#"fn f(a: Channel<int, int>, b: Channel) void {
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-108", "TYPE-108"]));
    assert_eq!(messages(src)[0], "`Channel` expects 1 type argument(s), found 2");
}

#[test]
fn a_value_that_is_not_send_cannot_be_sent() {
    let src = r#"struct Plain {
    n: int,
}

fn mistakes(p: Plain, s: Shared<int>) void {
    let c = Channel.new()
    c.send(p)
    let d = Channel.new()
    d.send(s)
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-155", "TYPE-155"]));
    let text = messages(src);
    assert_eq!(
        text[0],
        "`Channel.send` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`"
    );
    assert!(text[1].contains("the value has type `Shared<int>`"), "{}", text[1]);
}

#[test]
fn what_is_sendable_can_be_sent() {
    let src = r#"struct Okay {
    n: int,
}

impl Send for Okay {
}

fn fine(o: Okay, m: Mutex<Okay>, a: Atomic<int>, inner: Channel<int>) void {
    let c1 = Channel.new()
    c1.send(1)
    let c2 = Channel.new()
    c2.send("text")
    let c3 = Channel.new()
    c3.send(o)
    let c4 = Channel.new()
    c4.send(m)
    let c5 = Channel.new()
    c5.send(a)
    let c6 = Channel.new()
    c6.send(inner)
    let c7 = Channel.new()
    c7.send([1, 2, 3])
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_channel_goes_to_a_task_when_what_it_carries_is_send() {
    let good = r#"async fn run(c: Channel<int>) Task<int> {
    return c.len()
}

fn main() void {
    let c: Channel<int> = Channel.new()
    let t = Task.spawn(run(c))
}
"#;
    assert!(is_clean(good), "{:?}", codes(good));

    let bad = r#"struct Plain {
    n: int,
}

async fn run(c: Channel<Plain>) Task<int> {
    return 1
}

fn main() void {
    let c: Channel<Plain> = Channel.new()
    let t = Task.spawn(run(c))
}
"#;
    assert_eq!(codes(bad), (Stage::Sema, vec!["TYPE-147"]));
    assert!(messages(bad)[0].contains("`Channel<Plain>`, which is not `Send`"), "{}", messages(bad)[0]);
}

// ── Running ─────────────────────────────────────────────────────────────────

#[test]
fn values_come_out_in_the_order_they_went_in_and_close_ends_the_channel() {
    let src = r#"fn main() void {
    let c: Channel<int> = Channel.new()
    println(c.send(1))
    println(c.send(2))
    println(c.len())
    println(c.recv())
    println(c.try_recv())
    println(c.try_recv())
    c.close()
    println(c.is_closed())
    println(c.send(3))
    println(c.recv())
    println(c)
}
"#;
    assert_eq!(run(src, 1), "true\ntrue\n2\n1\n2\nnull\ntrue\nfalse\nnull\nChannel(0 queued, closed)\n");
}

#[test]
fn what_was_queued_before_the_close_can_still_be_received() {
    let src = r#"fn main() void {
    let c = Channel.bounded(2)
    c.send("a")
    c.send("b")
    c.close()
    println(c)
    while true {
        let v = c.recv()
        if v == null {
            break
        }
        println(v)
    }
}
"#;
    assert_eq!(run(src, 1), "Channel(2 queued, closed)\na\nb\n");
}

#[test]
fn a_channel_prints_how_many_values_it_holds() {
    let src = r#"fn main() void {
    let c: Channel<int> = Channel.new()
    println(c)
    c.send(1)
    c.send(2)
    println(c)
}
"#;
    assert_eq!(run(src, 1), "Channel(0 queued)\nChannel(2 queued)\n");
}

#[test]
fn what_is_sent_is_a_copy_and_a_channel_can_carry_a_channel() {
    let src = r#"struct Item {
    n: int,
    tags: List<int>,
}

impl Send for Item {
}

fn main() void {
    let c: Channel<Item> = Channel.new()
    let mut it = Item { n = 1, tags = [1, 2] }
    c.send(it)
    it.n = 99
    it.tags.push(3)
    let got = c.recv()
    println(got.n)
    println(got.tags.len())
    println(it.n)

    let outer: Channel<Channel<int>> = Channel.new()
    let inner: Channel<int> = Channel.new()
    outer.send(inner)
    let again = outer.recv()
    again.send(7)
    println(inner.recv())
    println(inner == again)
    let d = c
    d.send(Item { n = 5, tags = [] })
    println(c.len())
}
"#;
    assert_eq!(run(src, 1), "1\n2\n99\n7\ntrue\n1\n");
}

const PRODUCE: &str = r#"async fn produce(c: Channel<int>, base: int, k: int) Task<int> {
    for i in 0 .. k {
        c.send(base + i)
    }
    return k
}

async fn consume(c: Channel<int>, total: Atomic<int>) Task<int> {
    let mut count = 0
    while true {
        let v = c.recv()
        if v == null {
            break
        }
        total.fetch_add(v)
        count += 1
    }
    return count
}
"#;

#[test]
fn producers_and_consumers_on_a_bounded_channel_lose_and_repeat_nothing() {
    // Four tasks wait on one another through a channel of four places, so four workers.
    let src = format!(
        r#"{PRODUCE}
fn main() void {{
    let c: Channel<int> = Channel.bounded(4)
    let total = Atomic.new(0)
    let p1 = Task.spawn(produce(c, 0, 100))
    let p2 = Task.spawn(produce(c, 1000, 100))
    let c1 = Task.spawn(consume(c, total))
    let c2 = Task.spawn(consume(c, total))
    p1.join()
    p2.join()
    c.close()
    let a = c1.join()
    let b = c2.join()
    println(a + b)
    println(total.load())
}}
"#
    );
    for _ in 0..3 {
        assert_eq!(run(&src, 4), "200\n109900\n");
    }
}

#[test]
fn producers_and_consumers_on_an_unbounded_channel_work_at_any_worker_count() {
    // A send on an unbounded channel never waits, so the producers finish first and the consumers
    // then drain it, even with one worker.
    let src = format!(
        r#"{PRODUCE}
fn main() void {{
    let c: Channel<int> = Channel.new()
    let total = Atomic.new(0)
    let p1 = Task.spawn(produce(c, 0, 100))
    let p2 = Task.spawn(produce(c, 1000, 100))
    p1.join()
    p2.join()
    c.close()
    let k1 = Task.spawn(consume(c, total))
    let k2 = Task.spawn(consume(c, total))
    println(k1.join() + k2.join())
    println(total.load())
}}
"#
    );
    for workers in [1, 2, 4] {
        assert_eq!(run(&src, workers), "200\n109900\n", "workers = {workers}");
    }
}

#[test]
fn a_bounded_channel_holds_its_producer_until_the_reader_makes_room() {
    let src = r#"async fn produce(c: Channel<int>, k: int) Task<int> {
    for i in 0 .. k {
        c.send(i)
    }
    c.close()
    return k
}

fn main() void {
    let c: Channel<int> = Channel.bounded(2)
    let p = Task.spawn(produce(c, 10))
    let mut sum = 0
    let mut next = 0
    while true {
        let v = c.recv()
        if v == null {
            break
        }
        assert(v == next, "values arrive in the order they were sent")
        next += 1
        sum += v
    }
    p.join()
    println(sum)
    println(next)
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "45\n10\n", "workers = {workers}");
    }
}

#[test]
fn closing_lets_a_task_that_waits_for_a_value_finish() {
    let src = format!(
        r#"{PRODUCE}
fn main() void {{
    let c: Channel<int> = Channel.new()
    let total = Atomic.new(0)
    let t = Task.spawn(consume(c, total))
    c.close()
    println(t.join())
    println(total.load())
}}
"#
    );
    for workers in [2, 4] {
        assert_eq!(run(&src, workers), "0\n0\n", "workers = {workers}");
    }
}

#[test]
fn a_capacity_below_one_is_a_run_time_panic() {
    for capacity in ["0", "-3"] {
        let src = format!(
            "fn main() void {{\n    let c: Channel<int> = Channel.bounded({capacity})\n}}\n"
        );
        let text = panic_text(&src, 1);
        assert!(
            text.contains(&format!("`Channel.bounded` takes a capacity of at least 1, got {capacity}")),
            "{text}"
        );
    }
}

#[test]
fn a_channel_is_one_object_to_every_task_that_holds_it() {
    let src = r#"async fn put(c: Channel<int>, n: int) Task<int> {
    c.send(n)
    return n
}

fn main() void {
    let c: Channel<int> = Channel.new()
    let t = Task.spawn(put(c, 41))
    t.join()
    println(c.len())
    println(c.recv())
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "1\n41\n", "workers = {workers}");
    }
}

#[test]
fn a_bounded_channel_never_holds_more_than_its_capacity() {
    // The producer fills the channel and waits. While nobody receives, the length stays at the
    // capacity: a channel that let one more in would show it.
    let src = r#"async fn fill(c: Channel<int>) Task<int> {
    for i in 0 .. 20 {
        c.send(i)
    }
    c.close()
    return 20
}

fn main() void {
    let c: Channel<int> = Channel.bounded(2)
    let p = Task.spawn(fill(c))
    while c.len() < 2 {
    }
    for i in 0 .. 3000 {
        assert(c.len() == 2, "a full channel stays at its capacity while nobody receives")
    }
    let mut got = 0
    while true {
        let v = c.recv()
        if v == null {
            break
        }
        got += 1
    }
    p.join()
    println(got)
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "20\n", "workers = {workers}");
    }
}

#[test]
fn a_value_that_cannot_be_copied_is_refused_at_run_time_and_the_channel_is_named() {
    // Sema refuses it (`TYPE-155`) wherever the type is known; this program skips sema to reach the
    // check that the run time keeps.
    let src = r#"fn main() void {
    let c = Channel.new()
    c.send(Shared.new(1))
}
"#;
    let text = run_unchecked(src).expect_err("a value that cannot be copied must be refused");
    assert!(text.contains("cannot be sent through a `Channel`"), "{text}");
}
