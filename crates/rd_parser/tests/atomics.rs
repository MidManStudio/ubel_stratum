//! `Atomic<T>` and `MemoryOrder` (docs/ASYNC_SYNC_DESIGN.md, AS5a).
//!
//! An `Atomic<T>` holds an integer of any width or a `bool` that threads read and change without a
//! lock of the program's. The `.ubl` fixtures show whole programs accepted, run or rejected. These
//! tests pin what a fixture cannot see: that no update is lost between tasks, that a narrow width
//! wraps where the plain integer does, that a handle is one object however it travels, the wording
//! of `TYPE-149` and `TYPE-150`, and that a lock taken by `SyncShared` is waited for through the
//! executor under contention.

use ubel_stratum::ast::arena::AstArena;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use ubel_stratum::interpreter::{DefaultExecutor, Executor, Interpreter, Lend};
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

/// Run on `executor` (two workers) and give back what the program printed.
fn run_on(source: &str, executor: Arc<dyn Executor>) -> String {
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
    interp.set_worker_count(2);
    interp.set_executor(executor);
    let result = interp.run_program(&program).map(|_| ());
    let output = ubel_stratum::builtins::global::io::take_captured_output();
    result.unwrap_or_else(|e| panic!("program should finish, ended with: {e}"));
    output
}

fn run(source: &str, workers: usize) -> String {
    let (output, result) = run_with(source, workers);
    result.unwrap_or_else(|e| panic!("program should finish, ended with: {e}"));
    output
}

fn panic_text(source: &str, workers: usize) -> String {
    run_with(source, workers).1.expect_err("program should panic")
}

fn main_with(body: &str) -> String {
    format!("fn main() void {{\n{body}}}\n")
}

// ── What an Atomic holds, and where it can be made (sema) ────────

#[test]
fn an_atomic_can_be_made_in_every_tier() {
    for tier in ["high", "mid", "low"] {
        let src = format!("@tier({tier})\nfn make() Atomic<int> {{\n    return Atomic.new(1)\n}}\n\nfn main() void {{\n}}\n");
        assert!(is_clean(&src), "tier {tier}: {:?}", codes(&src).1);
    }
}

#[test]
fn an_atomic_holds_an_integer_of_any_width_or_a_bool() {
    let src = r#"fn go(a: Atomic<int>, b: Atomic<long>, c: Atomic<i8>, d: Atomic<i16>, e: Atomic<i32>, f: Atomic<i64>,
      g: Atomic<u8>, h: Atomic<u16>, i: Atomic<u32>, j: Atomic<u64>, k: Atomic<isize>, l: Atomic<usize>,
      m: Atomic<uint>, n: Atomic<ulong>, o: Atomic<bool>) void {
}

fn main() void {
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

#[test]
fn an_atomic_cannot_hold_anything_else() {
    let cases: [(&str, &str); 4] = [
        ("let a = Atomic.new(\"text\")", "string"),
        ("let a = Atomic.new(1.5)", "double"),
        ("let a = Atomic.new([\"a\", \"b\"])", "List<string>"),
        ("let a: Atomic<string> = Atomic.new(\"x\")", "string"),
    ];
    for (line, shown) in cases {
        let src = main_with(&format!("    {line}\n"));
        let got = codes(&src);
        assert_eq!(got.0, Stage::Sema, "{line}");
        assert!(got.1.contains(&"TYPE-149"), "{line}: {:?}", got.1);
        assert!(
            messages(&src).iter().any(|m| m == &format!("an `Atomic` holds an integer or a `bool`, not `{shown}`")),
            "{line}: {:?}", messages(&src)
        );
    }
}

#[test]
fn an_atomic_written_as_a_type_is_checked_on_its_own() {
    let src = "fn go(a: Atomic<string>) void {\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-149"]));
}

#[test]
fn an_atomic_can_be_generic_in_what_it_holds() {
    let src = r#"fn same<T>(a: Atomic<T>) Atomic<T> {
    return a
}

fn main() void {
    let a = Atomic.new(5)
    let b: Atomic<int> = same(a)
    println(b.fetch_add(1))
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
    assert_eq!(run(src, 1), "5\n");
}

#[test]
fn a_struct_is_not_an_atomic_element() {
    let src = "struct P {\n    n: int,\n}\n\nfn go(p: P) void {\n    let a = Atomic.new(p)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-149"]));
}

#[test]
fn an_atomic_takes_exactly_one_type_argument() {
    let src = "fn go(a: Atomic<int, int>) void {\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src).1, vec!["TYPE-108"]);
}

// ── The methods (sema) ───────────────────────────────────────────

#[test]
fn the_methods_are_typed_by_what_the_atomic_holds() {
    let src = main_with(
        "    let a = Atomic.new(5)\n    let x: int = a.load()\n    a.store(1)\n    let y: int = a.swap(2)\n    let z: int = a.fetch_add(1)\n    let w: int = a.fetch_sub(1)\n    let v: int = a.fetch_min(1)\n    let u: int = a.fetch_max(9)\n    let t: int = a.fetch_and(3)\n    let s: int = a.fetch_or(3)\n    let r: int = a.fetch_xor(3)\n    let q: bool = a.compare_exchange(1, 2)\n    let f = Atomic.new(false)\n    let p: bool = f.fetch_and(true)\n",
    );
    assert!(is_clean(&src), "{:?}", codes(&src).1);
}

#[test]
fn a_narrow_atomic_takes_its_own_width() {
    let ok = main_with("    let a: Atomic<u8> = Atomic.new(250)\n    a.fetch_add(10)\n    let x: u8 = a.load()\n");
    assert!(is_clean(&ok), "{:?}", codes(&ok).1);
    let wrong = main_with("    let a: Atomic<u8> = Atomic.new(250)\n    let x: int = a.load()\n");
    assert_eq!(codes(&wrong).1, vec!["TYPE-101"]);
}

#[test]
fn the_methods_report_what_does_not_fit() {
    let cases: [(&str, &str); 7] = [
        ("a.store(\"x\")", "TYPE-101"),
        ("a.swap(true)", "TYPE-101"),
        ("a.compare_exchange(1, \"x\")", "TYPE-101"),
        ("a.fetch_add(1.5)", "TYPE-101"),
        ("a.load(1)", "TYPE-101"),
        ("a.zap()", "TYPE-104"),
        ("a.compare_exchange(1)", "TYPE-102"),
    ];
    for (call, code) in cases {
        let src = format!("fn go(a: Atomic<int>) void {{\n    {call}\n}}\n\nfn main() void {{\n}}\n");
        assert_eq!(codes(&src).1, vec![code], "{call}");
    }
}

#[test]
fn a_bool_atomic_has_the_bit_operations_only() {
    let src = "fn go(f: Atomic<bool>) void {\n    f.fetch_add(true)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src).1, vec!["TYPE-104"]);
    assert_eq!(messages(src), vec!["type `Atomic<bool>` has no method `fetch_add`"]);
}

#[test]
fn an_unsettled_literal_is_shown_as_int_in_the_message() {
    let src = main_with("    let a = Atomic.new(5)\n    a.zap()\n");
    assert_eq!(messages(&src), vec!["type `Atomic<int>` has no method `zap`"]);
}

// ── The orderings (sema) ─────────────────────────────────────────

#[test]
fn every_ordering_an_operation_accepts_is_accepted() {
    let loads  = ["Relaxed", "Acquire", "SeqCst"];
    let stores = ["Relaxed", "Release", "SeqCst"];
    let rmw    = ["Relaxed", "Acquire", "Release", "AcqRel", "SeqCst"];
    let mut body = String::from("    let a = Atomic.new(0)\n");
    for o in loads  { body += &format!("    a.load(MemoryOrder.{o})\n"); }
    for o in stores { body += &format!("    a.store(1, MemoryOrder.{o})\n"); }
    for o in rmw {
        body += &format!("    a.swap(1, MemoryOrder.{o})\n    a.fetch_add(1, MemoryOrder.{o})\n    a.compare_exchange(1, 2, MemoryOrder.{o})\n");
    }
    let src = main_with(&body);
    assert!(is_clean(&src), "{:?}", codes(&src).1);
}

#[test]
fn an_ordering_that_is_written_and_not_accepted_is_an_error() {
    let cases: [(&str, &str, &str); 4] = [
        ("a.load(MemoryOrder.Release)", "load", "Release"),
        ("a.load(MemoryOrder.AcqRel)", "load", "AcqRel"),
        ("a.store(1, MemoryOrder.Acquire)", "store", "Acquire"),
        ("a.store(1, MemoryOrder.AcqRel)", "store", "AcqRel"),
    ];
    for (call, method, order) in cases {
        let src = format!("fn go(a: Atomic<int>) void {{\n    {call}\n}}\n\nfn main() void {{\n}}\n");
        assert_eq!(codes(&src), (Stage::Sema, vec!["TYPE-150"]), "{call}");
        assert_eq!(messages(&src), vec![format!("`{method}` does not take `MemoryOrder.{order}`")], "{call}");
    }
}

#[test]
fn an_ordering_has_to_be_a_memory_order() {
    let src = "fn go(a: Atomic<int>) void {\n    a.load(Ordering.Less)\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src).1, vec!["TYPE-101"]);
}

// ── Send and Sync (sema) ─────────────────────────────────────────

#[test]
fn an_atomic_can_be_given_to_a_task_and_held_by_a_struct_that_crosses() {
    let src = r#"struct Stats {
    hits: Atomic<int>,
}

impl Send for Stats {
}

async fn count(a: Atomic<int>, s: Stats) Task<int> {
    return a.fetch_add(1)
}

fn main() void {
    let a = Atomic.new(0)
    let t = Task.spawn(count(a, Stats { hits = a }))
    t.join()
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
}

// ── Running ──────────────────────────────────────────────────────

#[test]
fn the_operations_do_what_their_names_say() {
    let src = main_with(
        "    let a = Atomic.new(5)\n    println(a.load())\n    a.store(7)\n    println(a.swap(9))\n    println(a.fetch_add(1))\n    println(a.fetch_sub(3))\n    println(a.load())\n    println(a.compare_exchange(7, 100))\n    println(a.compare_exchange(7, 200))\n    println(a.load())\n",
    );
    assert_eq!(run(&src, 1), "5\n7\n9\n10\n7\ntrue\nfalse\n100\n");
}

#[test]
fn min_max_and_the_bit_operations_give_the_value_before() {
    let src = main_with(
        "    let a = Atomic.new(100)\n    println(a.fetch_max(150))\n    println(a.fetch_min(3))\n    println(a.load())\n    let b = Atomic.new(12)\n    println(b.fetch_and(10))\n    println(b.fetch_or(1))\n    println(b.fetch_xor(15))\n    println(b.load())\n",
    );
    assert_eq!(run(&src, 1), "100\n150\n3\n12\n8\n9\n6\n");
}

#[test]
fn a_bool_atomic_runs_the_bit_operations() {
    let src = main_with(
        "    let f = Atomic.new(true)\n    println(f.fetch_and(false))\n    println(f.load())\n    println(f.fetch_or(true))\n    println(f.fetch_xor(true))\n    println(f.load())\n",
    );
    assert_eq!(run(&src, 1), "true\nfalse\nfalse\ntrue\nfalse\n");
}

#[test]
fn a_narrow_width_wraps_where_the_plain_integer_does() {
    let src = main_with(
        "    let a: Atomic<u8> = Atomic.new(250)\n    a.fetch_add(10)\n    println(a.load())\n    let b: Atomic<i8> = Atomic.new(127)\n    b.fetch_add(1)\n    println(b.load())\n    let c: Atomic<u8> = Atomic.new(255)\n    println(c.fetch_min(1))\n    println(c.load())\n",
    );
    assert_eq!(run(&src, 1), "4\n-128\n255\n1\n");
}

#[test]
fn the_orderings_are_accepted_when_the_program_runs() {
    let src = main_with(
        "    let a = Atomic.new(1)\n    a.store(2, MemoryOrder.Release)\n    println(a.load(MemoryOrder.Acquire))\n    println(a.fetch_add(1, MemoryOrder.Relaxed))\n    println(a.compare_exchange(3, 4, MemoryOrder.AcqRel))\n    println(a.load(MemoryOrder.SeqCst))\n",
    );
    assert_eq!(run(&src, 1), "2\n2\ntrue\n4\n");
}

#[test]
fn an_ordering_that_came_from_a_variable_is_checked_when_the_program_runs() {
    let cases: [(&str, &str, &str); 4] = [
        ("a.load(o)", "load", "Release"),
        ("a.load(o)", "load", "AcqRel"),
        ("a.store(1, o)", "store", "Acquire"),
        ("a.store(1, o)", "store", "AcqRel"),
    ];
    for (call, method, order) in cases {
        let src = main_with(&format!("    let a = Atomic.new(1)\n    let o = MemoryOrder.{order}\n    {call}\n"));
        let text = panic_text(&src, 1);
        assert!(text.contains(&format!("`{method}` does not take `MemoryOrder.{order}`")), "{call} {order}: {text}");
    }
}

#[test]
fn an_ordering_that_suits_the_operation_runs_when_it_came_from_a_variable() {
    let src = main_with(
        "    let a = Atomic.new(1)\n    let r = MemoryOrder.Release\n    let q = MemoryOrder.Acquire\n    let x = MemoryOrder.AcqRel\n    a.store(2, r)\n    println(a.load(q))\n    println(a.fetch_add(1, x))\n    println(a.fetch_add(1, r))\n    println(a.fetch_add(1, q))\n",
    );
    assert_eq!(run(&src, 1), "2\n2\n3\n4\n");
}

#[test]
fn a_print_shows_the_value() {
    let src = main_with("    let a = Atomic.new(6)\n    println(a)\n    let f = Atomic.new(true)\n    println(f)\n");
    assert_eq!(run(&src, 1), "Atomic(6)\nAtomic(true)\n");
}

// ── One object, however the handle travels ───────────────────────

const BUMP: &str = "async fn bump(a: Atomic<int>, k: int) Task<int> {\n    for i in 0 .. k {\n        a.fetch_add(1)\n    }\n    return k\n}\n\n";

#[test]
fn four_tasks_lose_no_increment() {
    let src = format!(
        "{BUMP}fn main() void {{\n    let a = Atomic.new(0)\n    let t1 = Task.spawn(bump(a, 1000))\n    let t2 = Task.spawn(bump(a, 1000))\n    let t3 = Task.spawn(bump(a, 1000))\n    let t4 = Task.spawn(bump(a, 1000))\n    t1.join()\n    t2.join()\n    t3.join()\n    t4.join()\n    println(a.load())\n}}\n"
    );
    assert_eq!(run(&src, 4), "4000\n");
}

#[test]
fn a_copy_of_the_handle_is_the_same_object() {
    let src = main_with(
        "    let a = Atomic.new(1)\n    let b = a\n    b.fetch_add(10)\n    println(a.load())\n    println(a == b)\n    println(a == Atomic.new(11))\n",
    );
    assert_eq!(run(&src, 1), "11\ntrue\nfalse\n");
}

#[test]
fn a_static_that_holds_an_atomic_is_one_object_in_every_worker() {
    let src = r#"static HITS: Atomic<int> = Atomic.new(0)

async fn hit() Task<int> {
    return HITS.fetch_add(1)
}

fn main() void {
    let a = Task.spawn(hit())
    let b = Task.spawn(hit())
    a.join()
    b.join()
    println(HITS.load())
}
"#;
    assert_eq!(run(src, 2), "2\n");
}

#[test]
fn an_atomic_held_by_a_struct_in_a_sync_shared_is_still_the_one_object() {
    // The `SyncShared` hands out a private copy of its contents, and the copy holds the same atomic.
    let src = r#"struct Stats {
    hits: Atomic<int>,
    name: string,
}

impl Send for Stats {
}

async fn hit(w: SyncShared<Stats>) Task<int> {
    return w.hits.fetch_add(1)
}

fn main() void {
    let a = Atomic.new(0)
    let w = SyncShared.new(Stats { hits = a, name = "s" })
    let t1 = Task.spawn(hit(w))
    let t2 = Task.spawn(hit(w))
    t1.join()
    t2.join()
    w.hits.fetch_add(10)
    println(a.load())
}
"#;
    assert_eq!(run(src, 2), "12\n");
}

#[test]
fn an_atomic_handed_back_by_a_task_is_the_same_object() {
    let src = r#"async fn make() Task<Atomic<int>> {
    return Atomic.new(7)
}

async fn add(a: Atomic<int>) Task<int> {
    return a.fetch_add(1)
}

fn main() void {
    let m = Task.spawn(make())
    let a = m.join()
    let t = Task.spawn(add(a))
    t.join()
    println(a.load())
}
"#;
    assert_eq!(run(src, 2), "8\n");
}

// ── A SyncShared that is waited for through the executor ─────────

#[test]
fn a_sync_shared_that_tasks_and_main_contend_for_loses_no_update() {
    let src = r#"struct Counter {
    n: int,
}

impl Send for Counter {
}

extend Counter {
    fn slow(self, k: int) int {
        for i in 0 .. k {
            self.n += 1
        }
        return self.n
    }
}

async fn work(w: SyncShared<Counter>, k: int) Task<int> {
    return w.slow(k)
}

fn main() void {
    let w = SyncShared.new(Counter { n = 0 })
    let a = Task.spawn(work(w, 20000))
    let b = Task.spawn(work(w, 20000))
    let c = Task.spawn(work(w, 20000))
    let m = w.slow(20000)
    a.join()
    b.join()
    c.join()
    println(w.n)
}
"#;
    for workers in [1, 2, 4] {
        assert_eq!(run(src, workers), "80000\n", "workers {workers}");
    }
}

/// The default executor, counting the waits that the thread running `main` makes through it.
struct CountsMainParks {
    inner:      DefaultExecutor,
    main:       Mutex<Option<ThreadId>>,
    main_parks: AtomicUsize,
}

impl Executor for CountsMainParks {
    fn run(&self, lend: Lend<'_>) -> Result<(), String> {
        // `run` is called on the thread that runs `main`.
        *self.main.lock().unwrap() = Some(std::thread::current().id());
        self.inner.run(lend)
    }

    fn park_until(&self, ready: &dyn Fn() -> bool) {
        if *self.main.lock().unwrap() == Some(std::thread::current().id()) {
            self.main_parks.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.park_until(ready)
    }

    fn wake(&self) {
        self.inner.wake()
    }
}

/// A task holds the lock of a `SyncShared` until another task, that is slow to start, lets it go;
/// `main` asks for the lock in the meantime, so it has to wait.
const MAIN_WAITS_FOR_A_LOCK: &str = r#"struct Gate {
    n: int,
}

impl Send for Gate {
}

extend Gate {
    fn hold(self, ready: Atomic<bool>, go: Atomic<bool>) int {
        ready.store(true)
        while !go.load() {
        }
        return self.n
    }
}

async fn holder(w: SyncShared<Gate>, ready: Atomic<bool>, go: Atomic<bool>) Task<int> {
    return w.hold(ready, go)
}

async fn releaser(go: Atomic<bool>) Task<int> {
    let mut i = 0
    while i < 200000 {
        i += 1
    }
    go.store(true)
    return 0
}

fn main() void {
    let w = SyncShared.new(Gate { n = 5 })
    let ready = Atomic.new(false)
    let go = Atomic.new(false)
    let h = Task.spawn(holder(w, ready, go))
    while !ready.load() {
    }
    let r = Task.spawn(releaser(go))
    println(w.n)
    h.join()
    r.join()
}
"#;

#[test]
fn a_lock_that_main_waits_for_is_waited_for_through_the_executor() {
    // The executor is shown a wait by `main` when `main` finds the lock taken. The release is slow
    // to come, so `main` finds it taken; a run that does not is tried again.
    let mut parks = 0;
    for _ in 0..3 {
        let exec = Arc::new(CountsMainParks {
            inner:      DefaultExecutor::new(),
            main:       Mutex::new(None),
            main_parks: AtomicUsize::new(0),
        });
        let out = run_on(MAIN_WAITS_FOR_A_LOCK, exec.clone());
        assert_eq!(out, "5\n");
        parks = exec.main_parks.load(Ordering::SeqCst);
        if parks > 0 { break; }
    }
    assert!(parks > 0, "main waited for the lock and the executor was not asked to park it");
}

// ── The prelude's MemoryOrder ────────────────────────────────────

#[test]
fn memory_order_is_an_enum_of_the_five_orderings() {
    let src = r#"fn name(o: MemoryOrder) string {
    match o {
        MemoryOrder.Relaxed => { return "relaxed" }
        MemoryOrder.Acquire => { return "acquire" }
        MemoryOrder.Release => { return "release" }
        MemoryOrder.AcqRel => { return "acqrel" }
        MemoryOrder.SeqCst => { return "seqcst" }
    }
}

fn main() void {
    println(name(MemoryOrder.AcqRel))
    println(name(MemoryOrder.SeqCst))
}
"#;
    assert_eq!(run(src, 1), "acqrel\nseqcst\n");
}

#[test]
fn a_program_that_declares_its_own_memory_order_keeps_it() {
    let src = r#"enum MemoryOrder {
    Fast,
    Slow,
}

fn main() void {
    let o = MemoryOrder.Fast
    println(o == MemoryOrder.Slow)
}
"#;
    assert!(is_clean(src), "{:?}", codes(src));
    assert_eq!(run(src, 1), "false\n");
}
