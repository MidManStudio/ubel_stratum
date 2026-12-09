//! `Mutex<T>`, `RwLock<T>` and their guards (docs/ASYNC_SYNC_DESIGN.md, AS5b).
//!
//! A lock is a shared handle. `m.lock()`, `rw.read()` and `rw.write()` take it and give a guard,
//! bound by `using`, that holds it until the block ends. The guard holds a private copy of the
//! contents, looked through for fields, indexes and methods, with `*g` as the whole value; the copy
//! is put back when the block ends, and dropped when a panic unwinds through it. The `.ubl` fixtures
//! show whole programs accepted, run or rejected. These tests pin what a fixture cannot see: that no
//! update is lost between tasks, that readers share and writers do not, that a task that reaches a
//! lock it holds is told so, what a panic leaves behind, and the wording of `TYPE-151` to `TYPE-154`.
//!
//! A statement that starts with `*g` continues the line before it, because statements need no
//! terminator: the programs here end the line before with `;`.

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

fn fresh() Mutex<Counter> {
    return Mutex.new(Counter { n = 0, items = List.new() })
}

"#;

fn counter_main(body: &str) -> String {
    format!("{COUNTER}fn main() void {{\n{body}}}\n")
}

// ── Where it can be made, and what can go in (sema) ──────────────

#[test]
fn a_lock_can_be_made_in_every_tier() {
    for tier in ["high", "mid", "low"] {
        let src = format!(
            "@tier({tier})\nfn make() Mutex<int> {{\n    return Mutex.new(1)\n}}\n\n@tier({tier})\nfn make_rw() RwLock<int> {{\n    return RwLock.new(1)\n}}\n\nfn main() void {{\n}}\n"
        );
        assert!(is_clean(&src), "tier {tier}: {:?}", codes(&src).1);
    }
}

#[test]
fn the_guard_types_can_be_written_in_a_signature() {
    let src = r#"fn a(g: MutexGuard<int>) void {
}

fn b(g: RwLockReadGuard<int>) void {
}

fn c(g: RwLockWriteGuard<int>) void {
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_lock_takes_exactly_one_type_argument() {
    let src = "fn go(m: Mutex<int, int>) void {\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src).1, vec!["TYPE-108"]);
}

#[test]
fn what_is_sendable_can_go_into_a_lock() {
    let src = r#"struct Point {
    x: int,
}

impl Send for Point {
}

fn go(a: Atomic<int>) void {
    let m1 = Mutex.new(1)
    let m2 = Mutex.new("text")
    let m3 = Mutex.new(Point { x = 1 })
    let m4 = RwLock.new([1, 2, 3])
    let m5 = RwLock.new(a)
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn a_struct_without_impl_send_cannot_go_into_a_lock() {
    let src = "struct Plain {\n    n: int,\n}\n\nfn go(p: Plain) void {\n    let a = Mutex.new(p)\n    let b = RwLock.new(p)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-151", "TYPE-151"]));
    assert_eq!(
        messages(src),
        vec![
            "`Mutex.new` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`",
            "`RwLock.new` needs a value that is `Send`, but the value has type `Plain`, which is not `Send`",
        ]
    );
}

#[test]
fn a_shared_cannot_go_into_a_lock() {
    let src = "fn go(s: Shared<int>) void {\n    let a = Mutex.new(s)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-151"]));
}

// ── The calls and the guards (sema) ──────────────────────────────

#[test]
fn the_calls_give_the_guard_of_what_the_lock_holds() {
    let src = counter_main(
        "    let m = fresh()\n    using let g = m.lock() {\n        let n: int = g.n\n        g.n = 3\n        g.n += 1\n        let whole: Counter = *g\n    }\n    let rw = RwLock.new(1)\n    using let r = rw.read() {\n        let x: int = *r\n    }\n    using let w = rw.write() {\n        *w = 2\n    }\n",
    );
    assert!(is_clean(&src), "{:?}", codes(&src).1);
}

#[test]
fn a_guard_is_looked_through_to_what_the_lock_holds() {
    let bad_field = counter_main("    let m = fresh()\n    using let g = m.lock() {\n        let x = g.zzz\n    }\n");
    assert_eq!(codes(&bad_field).1, vec!["TYPE-103"]);
    let wrong_type = counter_main("    let m = fresh()\n    using let g = m.lock() {\n        g.n = \"x\"\n    }\n");
    assert_eq!(codes(&wrong_type).1, vec!["TYPE-101"]);
    let method = counter_main("    let m = fresh()\n    using let g = m.lock() {\n        let n: int = g.bump()\n        g.items.push(1)\n    }\n");
    assert!(is_clean(&method), "{:?}", codes(&method).1);
}

#[test]
fn a_helper_can_take_the_guard() {
    let src = format!(
        "{COUNTER}fn helper(g: MutexGuard<Counter>) int {{\n    g.n += 10\n    return g.n\n}}\n\nfn peek(r: RwLockReadGuard<int>) int {{\n    return *r\n}}\n\nfn main() void {{\n}}\n"
    );
    assert!(is_clean(&src), "{:?}", codes(&src).1);
}

#[test]
fn the_calls_report_what_does_not_fit() {
    let cases: [(&str, &str); 4] = [
        ("m.read()", "TYPE-104"),
        ("rw.lock()", "TYPE-104"),
        ("m.zap()", "TYPE-104"),
        ("rw.write(1)", "TYPE-102"),
    ];
    for (call, code) in cases {
        let src = format!(
            "fn go(m: Mutex<int>, rw: RwLock<int>) void {{\n    using let g = {call} {{\n    }}\n}}\n\nfn main() void {{\n}}\n"
        );
        assert!(codes(&src).1.contains(&code), "{call}: {:?}", codes(&src).1);
    }
}

// ── The guard has to be bound by using (TYPE-152) ────────────────

#[test]
fn a_guard_bound_any_other_way_is_an_error() {
    let cases = ["let g = m.lock()", "m.lock()"];
    for body in cases {
        let src = format!("fn go(m: Mutex<int>) void {{\n    {body}\n}}\n\nfn main() void {{\n}}\n");
        assert_eq!(codes(&src), (Stage::Sema, vec!["TYPE-152"]), "{body}");
    }
    let rw = "fn go(rw: RwLock<int>) void {\n    let a = rw.read()\n    let b = rw.write()\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(rw), (Stage::Sema, vec!["TYPE-152", "TYPE-152"]));
    assert_eq!(
        messages("fn go(m: Mutex<int>) void {\n    let g = m.lock()\n}\n\nfn main() void {\n}\n"),
        vec!["`lock` gives a lock guard, which has to be bound by `using`, or the lock is never let go"]
    );
}

#[test]
fn several_guards_can_be_bound_by_one_using() {
    let src = "fn go(a: Mutex<int>, b: RwLock<int>) void {\n    using let x = a.lock(), let y = b.read() {\n        let s = *x + *y\n    }\n}\n\nfn main() void {\n}\n";
    assert!(is_clean(src), "{:?}", codes(src));
}

// ── A read guard only reads (TYPE-153) ───────────────────────────

#[test]
fn a_write_through_a_read_guard_is_an_error() {
    let src = r#"struct C {
    n: int,
    items: List<int>,
}

impl Send for C {
}

fn go(rw: RwLock<C>) void {
    using let r = rw.read() {
        r.n = 5
        r.n += 1
        r.items[0] = 2;
        *r = C { n = 1, items = List.new() }
    }
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-153", "TYPE-153", "TYPE-153", "TYPE-153"]));
    assert_eq!(
        messages(src)[0],
        "cannot write through a `RwLockReadGuard<C>`: a read guard only reads"
    );
}

#[test]
fn a_write_through_a_read_guard_kept_in_a_field_a_list_a_dictionary_or_a_tuple_is_an_error() {
    let src = r#"struct C {
    n: int,
    items: List<int>,
}

impl Send for C {
}

struct Holder {
    g: RwLockReadGuard<C>,
}

struct Wrap<T> {
    v: T,
}

fn go(rw: RwLock<C>) void {
    using let r = rw.read() {
        let h = Holder { g = r }
        h.g.n = 5
        h.g.items[0] = 2
        let l = [r]
        l[0].n = 6
        let d = { "k" = r }
        d["k"].n = 7
        d["k"].items[0] = 8
        let t = (r, 3)
        t[0].n = 9
        let w = Wrap { v = r }
        w.v.n = 10
    }
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-153"; 7]));
    assert_eq!(
        messages(src)[0],
        "cannot write through a `RwLockReadGuard<C>`: a read guard only reads"
    );
}

#[test]
fn a_guard_variable_can_be_rebound_and_a_field_that_holds_one_replaced() {
    // Replacing a guard is not writing through it.
    let src = r#"struct C {
    n: int,
    items: List<int>,
}

impl Send for C {
}

struct Holder {
    g: RwLockReadGuard<C>,
}

fn main() void {
    let rw = RwLock.new(C { n = 1, items = List.new() })
    using let a = rw.read() {
        using let b = rw.read() {
            let mut h = a
            h = b
            let mut k = Holder { g = a }
            k.g = b
            println(h.n + k.g.n)
        }
    }
}
"#;
    assert_eq!(run(src, 1), "2\n");
}

#[test]
fn a_method_of_a_struct_is_checked_through_the_guard() {
    let src = counter_main(
        "    let m = fresh()\n    using let g = m.lock() {\n        g.nope()\n        g.bump(1)\n        let k: string = g.bump()\n    }\n",
    );
    assert_eq!(codes(&src), (Stage::Sema, vec!["TYPE-104", "TYPE-102", "TYPE-101"]));
    assert_eq!(messages(&src)[0], "type `MutexGuard<Counter>` has no method `nope`");
}

#[test]
fn a_method_of_a_list_is_checked_through_the_guard() {
    let src = r#"fn main() void {
    let m: Mutex<List<int>> = Mutex.new(List.new())
    using let g = m.lock() {
        g.push(1)
        let n: string = g.len()
        g.nope()
    }
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-101", "TYPE-104"]));
    assert_eq!(messages(src)[1], "type `MutexGuard<List<int>>` has no method `nope`");
}

#[test]
fn a_write_guard_and_a_mutex_guard_may_write_and_a_read_guard_may_read() {
    let src = r#"struct C {
    n: int,
}

impl Send for C {
}

fn go(rw: RwLock<C>, m: Mutex<C>) void {
    using let w = rw.write() {
        w.n = 5
        w.n += 1
    }
    using let g = m.lock() {
        g.n = 5
    }
    using let r = rw.read() {
        let x = r.n
        let whole = *r
    }
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

// ── A guard is not Send and not across await (TYPE-147, TYPE-154) ─

#[test]
fn a_guard_cannot_be_given_to_a_task() {
    let src = r#"async fn take(g: MutexGuard<int>) Task<int> {
    return 1
}

fn go(m: Mutex<int>) void {
    using let g = m.lock() {
        let t = Task.spawn(take(g))
    }
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147"]));
    assert!(messages(src)[0].contains("`MutexGuard<int>`, which is not `Send`"), "{:?}", messages(src));
}

#[test]
fn a_lock_can_be_given_to_a_task() {
    let src = r#"struct C {
    n: int,
}

impl Send for C {
}

async fn take(m: Mutex<C>, rw: RwLock<C>) Task<int> {
    return 1
}

fn go(m: Mutex<C>, rw: RwLock<C>) void {
    let t = Task.spawn(take(m, rw))
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn an_await_inside_a_block_that_holds_a_guard_is_an_error() {
    let src = r#"async fn fetch() Task<int> {
    return 1
}

async fn across(m: Mutex<int>) Task<int> {
    using let g = m.lock() {
        let x = await fetch()
    }
    return 1
}

fn main() void {
}
"#;
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-154"]));
    assert_eq!(
        messages(src),
        vec!["a lock guard is held across `await`: the task can resume on another thread while the lock stays held"]
    );
}

#[test]
fn an_await_before_or_after_the_block_is_fine() {
    let src = r#"async fn fetch() Task<int> {
    return 1
}

async fn around(m: Mutex<int>) Task<int> {
    let a = await fetch()
    using let g = m.lock() {
        let x = *g
    }
    let b = await fetch()
    return a + b
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn an_async_block_written_inside_the_block_starts_with_no_guard() {
    // The block runs somewhere else, later: the guard of the code around it is not live in it.
    let src = r#"async fn fetch() Task<int> {
    return 1
}

fn go(m: Mutex<int>) void {
    using let g = m.lock() {
        let t = async {
            await fetch()
        }
    }
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

// ── Running ──────────────────────────────────────────────────────

#[test]
fn a_mutex_guard_reads_writes_and_calls_methods_of_the_contents() {
    let src = counter_main(
        "    let m = fresh()\n    using let g = m.lock() {\n        g.n = 5\n        g.n += 1\n        println(g.n)\n        println(g.bump())\n        g.items.push(4)\n        println(g.items.len())\n    }\n    using let h = m.lock() {\n        println(h.n)\n        println(h.items[0])\n    }\n",
    );
    assert_eq!(run(&src, 1), "6\n7\n1\n7\n4\n");
}

#[test]
fn a_method_of_a_list_and_an_element_are_reached_through_the_guard() {
    let src = r#"fn main() void {
    let m = Mutex.new(List.new())
    using let g = m.lock() {
        g.push(1)
        g.push(2)
        g[0] = 9;
        g[1] += 1
        println(g.len())
        println(g[0])
        println(g[1])
    }
    using let h = m.lock() {
        println(h.len())
        println(h[0])
    }
}
"#;
    assert_eq!(run(src, 1), "2\n9\n3\n2\n9\n");
}

#[test]
fn star_is_the_whole_value_as_a_copy_and_star_assign_replaces_it() {
    let src = r#"fn main() void {
    let m = Mutex.new(5)
    using let g = m.lock() {
        *g += 1;
        *g = *g * 2
        println(*g)
    }
    println(m)
    let l = Mutex.new([1, 2])
    using let h = l.lock() {
        let copy = *h
        copy.push(3)
        println(copy.len())
        println(h.len())
    }
}
"#;
    assert_eq!(run(src, 1), "12\nMutex(12)\n3\n2\n");
}

#[test]
fn a_helper_that_takes_the_guard_changes_the_contents() {
    let src = format!(
        "{COUNTER}fn helper(g: MutexGuard<Counter>) int {{\n    g.n += 10\n    return g.n\n}}\n\nfn main() void {{\n    let m = fresh()\n    using let g = m.lock() {{\n        println(helper(g))\n    }}\n    using let h = m.lock() {{\n        println(h.n)\n    }}\n}}\n"
    );
    assert_eq!(run(&src, 1), "10\n10\n");
}

#[test]
fn a_read_guard_reads_and_a_write_guard_writes() {
    let src = counter_main(
        "    let rw = RwLock.new(Counter { n = 1, items = List.new() })\n    using let r = rw.read() {\n        println(r.n)\n    }\n    using let w = rw.write() {\n        w.n = 9\n    }\n    using let r2 = rw.read() {\n        println(r2.n)\n        println(r2)\n    }\n",
    );
    assert_eq!(run(&src, 1), "1\n9\nRwLockReadGuard(Counter {n: 9, items: []})\n");
}

#[test]
fn a_change_made_by_a_method_through_a_read_guard_is_not_kept() {
    // A read guard holds a copy and never writes it back; a method that changes it changes the copy.
    let src = counter_main(
        "    let rw = RwLock.new(Counter { n = 0, items = List.new() })\n    using let r = rw.read() {\n        r.items.push(4)\n        println(r.items.len())\n    }\n    using let r2 = rw.read() {\n        println(r2.items.len())\n    }\n",
    );
    assert_eq!(run(&src, 1), "1\n0\n");
}

#[test]
fn a_read_guard_is_still_refused_at_run_time_when_sema_did_not_see_the_write() {
    // Sema refuses a write through a read guard wherever it follows the path (`TYPE-153`); the
    // interpreter keeps its own refusal for whatever sema did not follow. These programs skip sema,
    // to reach it.
    let field = r#"struct C {
    n: int,
}

fn main() void {
    let rw = RwLock.new(C { n = 1 })
    using let r = rw.read() {
        let d = { "k" = r }
        d["k"].n = 5
    }
}
"#;
    let index = r#"fn main() void {
    let rw = RwLock.new([1, 2])
    using let r = rw.read() {
        let d = { "k" = r }
        d["k"][0] = 9
    }
}
"#;
    for src in [field, index] {
        let text = run_unchecked(src).expect_err("a read guard must refuse the write");
        assert!(text.contains("cannot write through a `RwLockReadGuard`: a read guard only reads"), "{text}");
    }
}

#[test]
fn several_guards_end_in_reverse_order_and_each_lets_its_lock_go() {
    let src = r#"fn main() void {
    let a = Mutex.new(1)
    let b = RwLock.new(2)
    using let x = a.lock(), let y = b.write() {
        *x += 10;
        *y += 20
    }
    using let x2 = a.lock(), let y2 = b.read() {
        println(*x2)
        println(*y2)
    }
}
"#;
    assert_eq!(run(src, 1), "11\n22\n");
}

#[test]
fn a_return_from_inside_the_block_keeps_the_changes_and_lets_the_lock_go() {
    let src = r#"fn bump(m: Mutex<int>) int {
    using let g = m.lock() {
        *g += 1;
        return *g
    }
    return 0
}

fn main() void {
    let m = Mutex.new(0)
    println(bump(m))
    println(bump(m))
    println(m)
}
"#;
    assert_eq!(run(src, 1), "1\n2\nMutex(2)\n");
}

#[test]
fn a_lock_is_one_object_however_the_handle_travels() {
    let src = r#"static TOTAL: Mutex<int> = Mutex.new(0)

async fn add() Task<int> {
    using let g = TOTAL.lock() {
        *g += 1
    }
    return 0
}

async fn make() Task<Mutex<int>> {
    return Mutex.new(40)
}

async fn bump(m: Mutex<int>) Task<int> {
    using let g = m.lock() {
        *g += 1
    }
    return 0
}

fn main() void {
    let a = Task.spawn(add())
    let b = Task.spawn(add())
    a.join()
    b.join()
    println(TOTAL)
    let m = Task.spawn(make()).join()
    Task.spawn(bump(m)).join()
    let same = m
    using let g = same.lock() {
        println(*g)
    }
    println(m == same)
}
"#;
    assert_eq!(run(src, 2), "Mutex(2)\n41\ntrue\n");
}

#[test]
fn a_print_shows_the_contents_as_they_were_last_kept() {
    let src = r#"fn main() void {
    let m = Mutex.new(3)
    let rw = RwLock.new("text")
    println(m)
    println(rw)
    using let g = m.lock() {
        println(g)
    }
}
"#;
    assert_eq!(run(src, 1), "Mutex(3)\nRwLock(text)\nMutexGuard(3)\n");
}

// ── Tasks ────────────────────────────────────────────────────────

const WORK: &str = r#"struct Counter {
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

async fn reader(rw: RwLock<Counter>, k: int) Task<int> {
    let mut seen = 0
    for i in 0 .. k {
        using let r = rw.read() {
            seen += r.n
        }
    }
    return seen
}

async fn writer(rw: RwLock<Counter>, k: int) Task<int> {
    for i in 0 .. k {
        using let w = rw.write() {
            w.n += 1
        }
    }
    return k
}

"#;

#[test]
fn four_tasks_lose_no_update_under_a_mutex() {
    let src = format!(
        "{WORK}fn main() void {{\n    let m = Mutex.new(Counter {{ n = 0 }})\n    let a = Task.spawn(work(m, 300))\n    let b = Task.spawn(work(m, 300))\n    let c = Task.spawn(work(m, 300))\n    let d = Task.spawn(work(m, 300))\n    a.join()\n    b.join()\n    c.join()\n    d.join()\n    using let g = m.lock() {{\n        println(g.n)\n    }}\n}}\n"
    );
    for workers in [1, 2, 4] {
        assert_eq!(run(&src, workers), "1200\n", "workers {workers}");
    }
}

#[test]
fn readers_and_writers_share_a_rwlock_without_losing_a_write() {
    let src = format!(
        "{WORK}fn main() void {{\n    let rw = RwLock.new(Counter {{ n = 0 }})\n    let w1 = Task.spawn(writer(rw, 200))\n    let w2 = Task.spawn(writer(rw, 200))\n    let r1 = Task.spawn(reader(rw, 200))\n    let r2 = Task.spawn(reader(rw, 200))\n    w1.join()\n    w2.join()\n    r1.join()\n    r2.join()\n    using let r = rw.read() {{\n        println(r.n)\n    }}\n}}\n"
    );
    for workers in [1, 2, 4] {
        assert_eq!(run(&src, workers), "400\n", "workers {workers}");
    }
}

// ── What goes wrong, and what a panic leaves ─────────────────────

#[test]
fn a_task_that_reaches_a_lock_it_holds_is_told_so() {
    let src = r#"fn main() void {
    let m = Mutex.new(0)
    using let g = m.lock() {
        using let h = m.lock() {
            *h += 1
        }
    }
}
"#;
    let text = panic_text(src, 1);
    assert!(text.contains("this `Mutex` is already locked by this task"), "{text}");
}

#[test]
fn a_write_lock_asked_for_while_a_read_lock_is_held_is_told_so() {
    let src = r#"fn main() void {
    let rw = RwLock.new(0)
    using let r = rw.read() {
        using let w = rw.write() {
            *w += 1
        }
    }
}
"#;
    let text = panic_text(src, 1);
    assert!(text.contains("this `RwLock` is already read-locked by this task"), "{text}");
}

#[test]
fn a_read_lock_asked_for_while_the_write_lock_is_held_is_told_so() {
    let src = r#"fn main() void {
    let rw = RwLock.new(0)
    using let w = rw.write() {
        using let r = rw.read() {
            println(*r)
        }
    }
}
"#;
    let text = panic_text(src, 1);
    assert!(text.contains("this `RwLock` is already write-locked by this task"), "{text}");
}

#[test]
fn a_read_lock_may_be_taken_again_by_the_thread_that_holds_one() {
    let src = r#"fn main() void {
    let rw = RwLock.new(7)
    using let a = rw.read() {
        using let b = rw.read() {
            println(*a + *b)
        }
    }
    using let w = rw.write() {
        println(*w)
    }
}
"#;
    assert_eq!(run(src, 1), "14\n7\n");
}

#[test]
fn a_panic_under_a_guard_discards_what_the_guard_changed() {
    // One worker runs the tasks in order: the first panics after it changed the copy, the second
    // reads. The panic of a task nobody joins does not end the program.
    let src = format!(
        "{COUNTER}async fn bad(m: Mutex<Counter>) Task<int> {{\n    using let g = m.lock() {{\n        g.bad()\n    }}\n    return 1\n}}\n\nasync fn read(m: Mutex<Counter>) Task<int> {{\n    using let g = m.lock() {{\n        return g.n\n    }}\n    return 0\n}}\n\nfn main() void {{\n    let m = fresh()\n    using let g = m.lock() {{\n        g.n = 1\n    }}\n    let a = Task.spawn(bad(m))\n    let b = Task.spawn(read(m))\n    println(b.join())\n}}\n"
    );
    assert_eq!(run(&src, 1), "1\n");
}

#[test]
fn a_panic_under_a_guard_reaches_the_caller_with_its_message() {
    let src = counter_main("    let m = fresh()\n    using let g = m.lock() {\n        g.bad()\n    }\n");
    assert!(panic_text(&src, 1).contains("boom after a change"));
}

#[test]
fn a_guard_that_has_ended_cannot_be_used() {
    let src = r#"fn leak(m: Mutex<int>) MutexGuard<int> {
    using let g = m.lock() {
        return g
    }
    return m.lock()
}

fn main() void {
    let m = Mutex.new(5)
    let g = leak(m)
    println(*g)
}
"#;
    // `return m.lock()` is refused by the checker; the program below leaks the guard the other way.
    assert_eq!(codes(src).1, vec!["TYPE-152"]);
    let leaked = r#"fn leak(m: Mutex<int>) MutexGuard<int> {
    using let g = m.lock() {
        return g
    }
    using let h = m.lock() {
        return h
    }
}

fn main() void {
    let m = Mutex.new(5)
    let g = leak(m)
    println(*g)
}
"#;
    let text = panic_text(leaked, 1);
    assert!(text.contains("has ended: its `using` block is over"), "{text}");
}

#[test]
fn a_closure_cannot_be_kept_in_a_lock() {
    // `unsafe impl Send` is the author's word that the struct may cross; the lock still refuses what
    // cannot be copied.
    let src = r#"struct Holder {
    f: fn(int) int,
}

unsafe impl Send for Holder {
}

fn main() void {
    let m = Mutex.new(Holder { f = fn(x) x })
}
"#;
    let text = panic_text(src, 1);
    assert!(text.contains("cannot be kept in a `Mutex`"), "{text}");
}
