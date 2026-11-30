//! `SyncShared<T>` with a lock of its own (docs/ASYNC_SYNC_DESIGN.md, AS4c).
//!
//! The contents of a `SyncShared` are plain data behind a lock, so every access takes the lock,
//! works on a private copy and puts it back. The `.ubl` fixtures show whole programs accepted, run
//! or rejected. These tests pin what a fixture cannot see: that no update is lost between tasks,
//! that a read is a copy, that a step that panics leaves the contents alone, that a task that
//! reaches a cell it already holds is told so instead of hanging, the wording of `TYPE-148`, and
//! the edges of the access rules (paths, nested handles, indexes, `Unique` and `Shared`).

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

/// Run a program that passes `check_source` with `workers` worker threads. Returns what it printed,
/// also when it ended in a panic, and the error text if it did.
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

// ── The shapes the tests share ───────────────────────────────────

const COUNTER: &str = r#"struct Counter {
    n: int,
    items: List<int>,
}

impl Send for Counter {
}

extend Counter {
    fn bump(self) int {
        self.n += 1
        return self.n
    }

    fn bad(self) void {
        self.n += 100
        assert(false, "boom after a change")
    }
}

fn fresh() SyncShared<Counter> {
    return SyncShared.new(Counter { n = 0, items = List.new() })
}

"#;

fn with_main(prelude: &str, body: &str) -> String {
    format!("{prelude}fn main() void {{\n{body}}}\n")
}

fn counter_main(body: &str) -> String {
    with_main(COUNTER, body)
}

// ── Where it can be made, and what can go in (sema) ──────────────

#[test]
fn a_sync_shared_can_be_made_in_every_tier() {
    for tier in ["high", "mid", "low"] {
        let src = format!("@tier({tier})\nfn make() SyncShared<int> {{\n    return SyncShared.new(1)\n}}\n\nfn main() void {{\n}}\n");
        assert!(is_clean(&src), "tier {tier}: {:?}", codes(&src).1);
    }
}

#[test]
fn unique_and_shared_are_still_low_tier_only() {
    let src = "fn main() void {\n    let u = Unique.new(1)\n    let s = Shared.new(2)\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TIER-014", "TIER-014"]));
}

#[test]
fn what_is_sendable_can_go_in() {
    let src = r#"struct Point {
    x: int,
}

impl Send for Point {
}

enum Shape {
    Dot(Point),
    Empty,
}

impl Send for Shape {
}

fn go(h: SyncShared<int>) void {
    let a = SyncShared.new(1)
    let b = SyncShared.new("text")
    let c = SyncShared.new(Point { x = 1 })
    let d = SyncShared.new(Shape.Empty)
    let e = SyncShared.new(h)
    let f = SyncShared.new([1, 2, 3])
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_struct_without_impl_send_cannot_go_in() {
    let src = "struct Plain {\n    n: int,\n}\n\nfn main() void {\n    let a = SyncShared.new(Plain { n = 1 })\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-148"]));
    assert_eq!(
        messages(src),
        vec!["`SyncShared.new` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`"]
    );
}

#[test]
fn a_shared_cannot_go_in() {
    let src = "fn take(s: Shared<int>) void {\n    let a = SyncShared.new(s)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-148"]));
    assert_eq!(
        messages(src),
        vec!["`SyncShared.new` needs a value that is `Send`, but the value has type `Shared<int>`, which is not `Send`"]
    );
}

#[test]
fn a_struct_that_holds_a_shared_cannot_go_in() {
    let src = "struct Holder {\n    s: Shared<int>,\n}\n\nfn take(h: Holder) void {\n    let a = SyncShared.new(h)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-148"]));
}

#[test]
fn store_checks_what_it_puts_in_too() {
    let src = "struct Plain {\n    n: int,\n}\n\nfn put(w: SyncShared<Plain>, p: Plain) void {\n    SyncShared.store(w, p)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-148"]));
    assert_eq!(
        messages(src),
        vec!["`SyncShared.store` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`"]
    );
}

#[test]
fn a_program_that_declares_its_own_send_is_not_asked() {
    let src = "trait Send {\n}\n\nstruct Plain {\n    n: int,\n}\n\nfn main() void {\n    let a = SyncShared.new(Plain { n = 1 })\n}\n";
    assert!(is_clean(src), "{:?}", codes(src));
}

// ── The four functions and the access rules (sema) ───────────────

#[test]
fn load_store_and_update_are_typed_by_the_contents() {
    let src = counter_main(
        "    let w = fresh()\n    let c: Counter = SyncShared.load(w)\n    SyncShared.store(w, c)\n    let d: Counter = SyncShared.update(w, fn(x) x)\n    let k = SyncShared.new(5)\n    let n: int = SyncShared.update(k, fn(x) x + 1)\n",
    );
    assert!(is_clean(&src), "{:?}", codes(&src));
}

#[test]
fn the_functions_report_what_does_not_fit() {
    let cases: [(&str, &str); 6] = [
        ("SyncShared.load(5)", "TYPE-101"),
        ("SyncShared.store(w, \"s\")", "TYPE-101"),
        ("SyncShared.update(w, fn(x) \"s\")", "TYPE-101"),
        ("SyncShared.update(w, 5)", "TYPE-101"),
        ("SyncShared.load(w, 1)", "TYPE-102"),
        ("SyncShared.store(w)", "TYPE-102"),
    ];
    for (call, code) in cases {
        let src = format!("fn go(w: SyncShared<int>) void {{\n    let r = {call}\n}}\n\nfn main() void {{\n}}\n");
        assert_eq!(codes(&src).1, vec![code], "{call}");
    }
}

#[test]
fn a_field_is_typed_through_the_handle() {
    let ok = counter_main("    let w = fresh()\n    let n: int = w.n\n    w.n = 3\n    w.n += 1\n");
    assert!(is_clean(&ok), "{:?}", codes(&ok));

    let missing = counter_main("    let w = fresh()\n    let x = w.zzz\n");
    assert_eq!(codes(&missing).1, vec!["TYPE-103"]);

    let wrong = counter_main("    let w = fresh()\n    w.n = \"x\"\n");
    assert_eq!(codes(&wrong).1, vec!["TYPE-101"]);
}

#[test]
fn a_field_is_typed_through_unique_and_shared_too() {
    let src = r#"struct Inner {
    k: int,
}

@tier(low)
fn go() void {
    let u = Unique.new(Inner { k = 1 })
    let s = Shared.new(Inner { k = 2 })
    let a: int = u.k
    let b: int = s.k
    let c: string = u.k
}

fn main() void {
}
"#;
    assert_eq!(codes(src).1, vec!["TYPE-101"]);
}

#[test]
fn a_field_is_typed_through_stacked_wrappers() {
    let src = r#"struct Counter {
    n: int,
}

impl Send for Counter {
}

@tier(low)
fn go(u: Unique<SyncShared<Counter>>) void {
    let a: int = u.n
    let b: string = u.n
}

fn main() void {
}
"#;
    assert_eq!(codes(src).1, vec!["TYPE-101"]);
}

// ── Reading and writing through a handle ─────────────────────────

#[test]
fn a_field_is_read_written_and_combined_through_a_handle() {
    let src = counter_main(
        "    let w = fresh()\n    w.n = 5\n    w.n += 1\n    w.n *= 2\n    assert(w.n == 12, \"read, write and compound\")\n    println(w.n)\n",
    );
    assert_eq!(run(&src, 1), "12\n");
}

#[test]
fn a_method_through_a_handle_keeps_its_change() {
    let src = counter_main(
        "    let w = fresh()\n    let a = w.bump()\n    let b = w.bump()\n    println(a)\n    println(b)\n    println(w.n)\n",
    );
    assert_eq!(run(&src, 1), "1\n2\n2\n");
}

#[test]
fn a_method_on_a_field_runs_on_the_contents() {
    let src = counter_main(
        "    let w = fresh()\n    w.items.push(4)\n    w.items.push(5)\n    println(w.items.len())\n    println(w.items[1])\n",
    );
    assert_eq!(run(&src, 1), "2\n5\n");
}

#[test]
fn an_element_is_read_written_and_combined_through_a_handle() {
    let src = counter_main(
        "    let w = fresh()\n    w.items.push(1)\n    w.items.push(2)\n    w.items[0] = 7\n    w.items[1] += 5\n    println(w.items[0])\n    println(w.items[1])\n    let xs = SyncShared.new([10, 20, 30])\n    xs[2] = 31\n    xs[0] += 1\n    println(xs[0])\n    println(xs[2])\n",
    );
    assert_eq!(run(&src, 1), "7\n7\n11\n31\n");
}

#[test]
fn a_nested_path_is_written_inside_the_lock() {
    let src = r#"struct Inner {
    k: int,
}

impl Send for Inner {
}

struct Outer {
    inner: Inner,
}

impl Send for Outer {
}

fn main() void {
    let w = SyncShared.new(Outer { inner = Inner { k = 1 } })
    w.inner.k = 9
    w.inner.k += 1
    println(w.inner.k)
}
"#;
    assert_eq!(run(src, 1), "10\n");
}

#[test]
fn load_gives_a_copy_and_store_replaces_the_contents() {
    let src = counter_main(
        "    let w = fresh()\n    w.n = 7\n    let copy = SyncShared.load(w)\n    copy.n = 100\n    println(w.n)\n    SyncShared.store(w, Counter { n = 1, items = List.new() })\n    println(w.n)\n    println(copy.n)\n",
    );
    assert_eq!(run(&src, 1), "7\n1\n100\n");
}

#[test]
fn a_read_of_a_list_is_a_copy_so_a_change_to_it_is_not_kept() {
    let src = counter_main(
        "    let w = fresh()\n    w.items.push(1)\n    let copy = w.items\n    copy.push(2)\n    println(copy.len())\n    println(w.items.len())\n",
    );
    assert_eq!(run(&src, 1), "2\n1\n");
}

#[test]
fn update_gives_the_closure_a_copy_and_keeps_what_it_returns() {
    let src = counter_main(
        "    let w = fresh()\n    w.n = 4\n    let r = SyncShared.update(w, fn(c) Counter { n = c.n + 10, items = c.items })\n    println(r.n)\n    println(w.n)\n    let k = SyncShared.new(5)\n    println(SyncShared.update(k, fn(x) x * 2))\n    println(SyncShared.load(k))\n",
    );
    assert_eq!(run(&src, 1), "14\n14\n10\n10\n");
}

#[test]
fn update_takes_a_function_of_the_program() {
    let src = r#"fn double(x: int) int {
    return x * 2
}

fn main() void {
    let k = SyncShared.new(4)
    println(SyncShared.update(k, double))
}
"#;
    assert_eq!(run(src, 1), "8\n");
}

#[test]
fn a_field_is_reached_through_unique_and_shared() {
    let src = r#"struct Inner {
    k: int,
}

@tier(low)
fn low_part() void {
    let u = Unique.new(Inner { k = 3 })
    u.k = 4
    println(u.k)
    let s = Shared.new(Inner { k = 5 })
    s.k += 1
    println(s.k)
}

fn main() void {
    low_part()
}
"#;
    assert_eq!(run(src, 1), "4\n6\n");
}

// ── A handle inside a handle ─────────────────────────────────────

const OUTER: &str = r#"struct Counter {
    n: int,
}

impl Send for Counter {
}

extend Counter {
    fn good(self) void {
        self.n += 1
    }
}

struct Outer {
    h: SyncShared<Counter>,
    tag: int,
}

impl Send for Outer {
}

"#;

#[test]
fn a_path_through_a_handle_that_holds_a_handle_reaches_the_inner_cell() {
    let src = with_main(
        OUTER,
        "    let w = SyncShared.new(Counter { n = 1 })\n    let o = SyncShared.new(Outer { h = w, tag = 0 })\n    o.h.n = 50\n    println(w.n)\n    o.h.n += 1\n    println(w.n)\n    o.h.good()\n    println(w.n)\n",
    );
    assert_eq!(run(&src, 1), "50\n51\n52\n");
}

#[test]
fn a_path_with_several_steps_after_a_nested_handle_stays_in_the_inner_cell() {
    // Two steps or more after the inner handle: a copy of the inner contents must never be written
    // in place of the contents.
    let src = r#"struct Inner {
    k: int,
}

impl Send for Inner {
}

struct Deep {
    inner: Inner,
    items: List<int>,
}

impl Send for Deep {
}

struct Outer {
    h: SyncShared<Deep>,
}

impl Send for Outer {
}

fn main() void {
    let d = SyncShared.new(Deep { inner = Inner { k = 1 }, items = List.new() })
    let o = SyncShared.new(Outer { h = d })
    o.h.inner.k = 9
    o.h.inner.k += 1
    o.h.items.push(4)
    println(d.inner.k)
    println(d.items.len())
}
"#;
    assert_eq!(run(src, 1), "10\n1\n");
}

#[test]
fn a_handle_inside_unique_or_shared_is_reached_through_both() {
    let src = r#"struct Counter {
    n: int,
}

impl Send for Counter {
}

@tier(low)
fn low_part() void {
    let u = Unique.new(SyncShared.new(Counter { n = 1 }))
    u.n = 5
    u.n += 1
    println(u.n)
    let s = Shared.new(SyncShared.new(Counter { n = 10 }))
    s.n += 2
    println(s.n)
}

fn main() void {
    low_part()
}
"#;
    assert_eq!(run(src, 1), "6\n12\n");
}

// ── Tasks ────────────────────────────────────────────────────────

#[test]
fn a_compound_assignment_is_one_locked_step_so_no_update_is_lost() {
    let src = format!(
        "{COUNTER}async fn work(w: SyncShared<Counter>, k: int) Task<int> {{\n    for i in 0 .. k {{\n        w.n += 1\n    }}\n    return k\n}}\n\nfn main() void {{\n    let w = fresh()\n    let a = Task.spawn(work(w, 500))\n    let b = Task.spawn(work(w, 500))\n    let c = Task.spawn(work(w, 500))\n    let d = Task.spawn(work(w, 500))\n    a.join()\n    b.join()\n    c.join()\n    d.join()\n    println(w.n)\n}}\n"
    );
    assert_eq!(run(&src, 4), "2000\n");
}

#[test]
fn a_method_is_one_locked_step_so_no_update_is_lost() {
    let src = format!(
        "{COUNTER}async fn work(w: SyncShared<Counter>, k: int) Task<int> {{\n    for i in 0 .. k {{\n        w.bump()\n    }}\n    return k\n}}\n\nfn main() void {{\n    let w = fresh()\n    let a = Task.spawn(work(w, 300))\n    let b = Task.spawn(work(w, 300))\n    let c = Task.spawn(work(w, 300))\n    a.join()\n    b.join()\n    c.join()\n    println(w.n)\n}}\n"
    );
    assert_eq!(run(&src, 3), "900\n");
}

#[test]
fn update_is_one_locked_step_so_no_update_is_lost() {
    let src = r#"async fn work(k: SyncShared<int>, times: int) Task<int> {
    for i in 0 .. times {
        SyncShared.update(k, fn(x) x + 1)
    }
    return times
}

fn main() void {
    let k = SyncShared.new(0)
    let a = Task.spawn(work(k, 400))
    let b = Task.spawn(work(k, 400))
    let c = Task.spawn(work(k, 400))
    a.join()
    b.join()
    c.join()
    println(SyncShared.load(k))
}
"#;
    assert_eq!(run(src, 3), "1200\n");
}

#[test]
fn the_handle_crosses_to_a_task_and_back_as_the_same_cell() {
    let src = r#"struct Counter {
    n: int,
}

impl Send for Counter {
}

async fn make() Task<SyncShared<Counter>> {
    return SyncShared.new(Counter { n = 7 })
}

async fn touch(w: SyncShared<Counter>) Task<int> {
    w.n += 1
    return w.n
}

fn main() void {
    let m = Task.spawn(make())
    let h = m.join()
    let t = Task.spawn(touch(h))
    println(t.join())
    println(h.n)
    let same = h
    println(h == same)
}
"#;
    assert_eq!(run(src, 2), "8\n8\ntrue\n");
}

#[test]
fn a_static_that_holds_a_handle_is_the_same_cell_in_every_worker() {
    let src = r#"static HITS: SyncShared<int> = SyncShared.new(0)

async fn bump() Task<int> {
    return SyncShared.update(HITS, fn(x) x + 1)
}

fn main() void {
    let a = Task.spawn(bump())
    let b = Task.spawn(bump())
    a.join()
    b.join()
    println(SyncShared.load(HITS))
}
"#;
    assert_eq!(run(src, 2), "2\n");
}

// ── What a step that goes wrong does ─────────────────────────────

#[test]
fn a_task_that_reaches_the_cell_it_already_holds_is_told_so() {
    let src = counter_main(
        "    let w = fresh()\n    let r = SyncShared.update(w, fn(c) Counter { n = w.n + 1, items = c.items })\n    println(r.n)\n",
    );
    let text = panic_text(&src, 1);
    assert!(text.contains("this `SyncShared` is already locked by this task"), "{text}");
}

#[test]
fn a_step_that_panics_leaves_the_contents_as_they_were() {
    // One worker runs the tasks in order: the first panics after it changed the copy, the second
    // reads. The panic of a task nobody joins does not end the program.
    let src = format!(
        "{COUNTER}async fn bad(w: SyncShared<Counter>) Task<int> {{\n    w.bad()\n    return 1\n}}\n\nasync fn read(w: SyncShared<Counter>) Task<int> {{\n    return w.n\n}}\n\nfn main() void {{\n    let w = fresh()\n    w.n = 1\n    let a = Task.spawn(bad(w))\n    let b = Task.spawn(read(w))\n    println(b.join())\n}}\n"
    );
    assert_eq!(run(&src, 1), "1\n");
}

#[test]
fn a_panic_inside_a_step_reaches_the_caller_with_its_message() {
    let src = counter_main("    let w = fresh()\n    w.bad()\n");
    assert!(panic_text(&src, 1).contains("boom after a change"));
}

#[test]
fn a_closure_cannot_be_kept_in_a_handle() {
    // `unsafe impl Send` is the author's word that the struct may cross; the cell still refuses
    // what cannot be copied.
    let src = r#"struct Holder {
    f: fn(int) int,
}

unsafe impl Send for Holder {
}

fn main() void {
    let w = SyncShared.new(Holder { f = fn(x) x })
}
"#;
    let text = panic_text(src, 1);
    assert!(text.contains("cannot be kept in a `SyncShared`"), "{text}");
}

// ── Printing and comparing ───────────────────────────────────────

#[test]
fn a_handle_prints_with_its_contents_and_compares_by_cell() {
    let src = r#"struct Counter {
    n: int,
}

impl Send for Counter {
}

fn main() void {
    let w = SyncShared.new(Counter { n = 3 })
    let v = SyncShared.new(Counter { n = 3 })
    let x = w
    println(w)
    println(w == x)
    println(w == v)
}
"#;
    assert_eq!(run(src, 1), "SyncShared(Counter {n: 3})\ntrue\nfalse\n");
}
