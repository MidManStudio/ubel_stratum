//! LOW structs that hold a `Unique`, natively (D32, slice S4b; provisional, docs/LOW_DESIGN.md). Each owning local has
//! an object of its own and a drop flag for every `Unique` in it, so `h.data` can be moved out alone; what a local
//! still owns is freed on every way out of its scope. Refused: what would have to drop such a value from somewhere
//! else (inside a struct, enum, list, optional or closure), and using one that no variable holds. The refusal tests
//! need no C compiler; the build-and-run tests need one (skipped without; `UBEL_REQUIRE_CC=1` makes that a failure).
//! Every run sets `UBEL_CHECK_LEAKS`, so a block still live at exit fails.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use ubel_llvm::driver::{self, BuildOptions, OptLevel};

const EXAMPLE: &str = include_str!("../examples/66_low_owned.ubl");
const EXAMPLE_OUT: &str = "22\n276\n51\n15\n41\n24\n60\n75\n4\n10\n8\n9\n4847\n101\n51\n19\n101\n6\n9\n28\n12\n9\n9\n";

const EDGES: &str = include_str!("../examples/67_low_owned_edges.ubl");
const EDGES_OUT: &str = "101\n40\n2\n35\n4\n5\n4\n1\n140\n17\n23\n0\n101\n2\n201\n2\n5\n3\n104\n5\n204\n5\n11\n6\n7\n400\n8\n200\n307\n8\n9\n300\n308\n4\n6\n10\n2\n2992\nh-made\n";

const PRELUDE: &str = "struct P {\n    x: int\n}\n\nstruct H {\n    data: Unique<P>\n    n: int\n}\n\n@tier(low)\nfn make() H {\n    return H { data = Unique.new(P { x = 1 }), n = 2 }\n}\n\n@tier(low)\nfn peek(h: &H) int {\n    return h.n\n}\n\nfn main() void {\n    run()\n}\n";

fn low(body: &str) -> String {
    format!("{PRELUDE}\n@tier(low)\nfn run() void {{\n{body}\n}}\n")
}

fn refused(source: &str, words: &str) {
    let msg = match ubel_llvm::compile(source) {
        Ok(_) => panic!("this program should be refused:\n{source}"),
        Err(e) => e.to_string(),
    };
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains(words), "expected `{words}` in: {msg}");
}

// -- Refusals ----------------------------------------------------------------------------------------------------------

#[test]
fn a_struct_with_a_unique_cannot_be_part_of_anything() {
    let run = "@tier(low)\nfn run() void {\n}\n";
    for (name, decl) in [
        ("struct", "struct O {\n    h: H\n}\n"),
        ("enum", "enum E {\n    A(H),\n    B,\n}\n"),
        ("list field", "struct O {\n    h: List<H>\n}\n"),
        ("optional field", "struct O {\n    h: H?\n}\n"),
        // The owning struct declared after the one that holds it: only the check made once all are known can tell.
        ("list of a later struct", "struct O {\n    h: List<Later>\n}\n\nstruct Later {\n    data: Unique<P>\n}\n"),
        ("list parameter", "@tier(low)\nfn f(xs: List<H>) void {\n}\n"),
        ("optional parameter", "@tier(low)\nfn f(x: H?) void {\n}\n"),
        ("function type", "@tier(low)\nfn f(g: fn(H) int) void {\n}\n"),
    ] {
        let msg = match ubel_llvm::compile(&format!("{PRELUDE}\n{decl}\n{run}")) {
            Ok(_) => panic!("{name}: this program should be refused"),
            Err(e) => e.to_string(),
        };
        assert!(msg.contains("a struct with a `Unique`, inside"), "{name}: {msg}");
    }
}

#[test]
fn a_value_that_no_variable_holds_cannot_be_looked_into_or_lent() {
    for body in [
        "    println(make().n)",
        "    println(make().data.x)",
        "    println(Unique.new(P { x = 1 }).x)",
        "    println(peek(&make()))",
        "    let r = &make()\n    println(r.n)",
    ] {
        refused(&low(body), "that no variable holds");
    }
}

#[test]
fn a_reference_to_one_is_only_passed_to_a_function() {
    let pick = "@tier(low)\nfn pick(h: &H) &H {\n    return h\n}\n";
    for body in [
        "    let h = make()\n    let r = &h\n    println(r.n)",
        "    let h = make()\n    let r = pick(&h)\n    println(r.n)",
        "    let h = make()\n    r := &h\n    println(r.n)",
    ] {
        refused(&format!("{PRELUDE}\n{pick}\n@tier(low)\nfn run() void {{\n{body}\n}}\n"), "keeping a reference");
    }
    let boxed = "@tier(low)\nfn boxed(h: &H) void {\n    let b = Unique.new(h)\n}\n";
    refused(&format!("{PRELUDE}\n{boxed}\n@tier(low)\nfn run() void {{\n}}\n"), "keeping a reference");
}

/// Sema refuses moving what another argument of the same call borrows.
#[test]
fn a_call_cannot_lend_and_give_away_the_same_value() {
    let f = "@tier(low)\nfn both(a: &H, b: H) int {\n    return a.n + b.n\n}\n";
    let source = format!("{PRELUDE}\n{f}\n@tier(low)\nfn run() void {{\n    let h = make()\n    println(both(&h, h))\n}}\n");
    let msg = match ubel_llvm::compile(&source) {
        Ok(_) => panic!("this program should not build"),
        Err(e) => e.to_string(),
    };
    assert!(msg.contains("after it was already moved"), "{msg}");
}

#[test]
fn a_closure_cannot_capture_a_struct_with_a_unique() {
    refused(&low("    let h = make()\n    let f = fn(a: int) {\n        return a + h.n\n    }\n    println(f(1))"), "capturing `h`");
}

#[test]
fn only_low_functions_hold_one() {
    let high = format!("{PRELUDE}\nfn run() void {{\n    let h = make()\n    println(h.n)\n}}\n");
    refused(&high, "outside a `@tier(low)` function");
    let discarded = format!("{PRELUDE}\nfn run() void {{\n    make()\n}}\n");
    refused(&discarded, "outside a `@tier(low)` function");
}

#[test]
fn the_pointee_must_be_droppable() {
    let run = "@tier(low)\nfn run() void {\n}\nfn main() void {\n}\n";
    refused(&format!("struct R {{\n    me: Unique<R>\n}}\n{run}"), "not of itself");
    refused(&format!("struct S {{\n    t: string\n}}\nstruct O {{\n    d: Unique<S>\n}}\n{run}"), "a `Unique` of this type");
}

#[test]
fn a_write_through_a_reference_is_refused() {
    let f = "@tier(low)\nfn f(h: &H) void {\n    h.data.set(P { x = 3 })\n}\n";
    refused(&format!("{PRELUDE}\n{f}\n@tier(low)\nfn run() void {{\n}}\n"), "`set` through a reference");
}

// -- Build and run ------------------------------------------------------------------------------------------------------

#[test]
fn the_example_runs_and_frees_every_block() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("owned");
    for (name, opt) in [("o0", OptLevel::O0), ("o2", OptLevel::O2)] {
        let exe = build(&scratch, name, EXAMPLE, opt, &[]);
        for stress in [None, Some("1")] {
            assert_eq!(stdout(&run_with(&exe, stress)), EXAMPLE_OUT, "{name} stress {stress:?}");
        }
    }
    if can_run_32_bit(&scratch) {
        let exe = build(&scratch, "m32", EXAMPLE, OptLevel::O2, &["-m32"]);
        assert_eq!(stdout(&run_with(&exe, None)), EXAMPLE_OUT, "32 bits");
    }
    // The leak count cannot see a block freed twice; AddressSanitizer's `free` does. (The generated code itself is not
    // instrumented, so a read of freed memory in it would go unnoticed.)
    if can_sanitize(&scratch) {
        let exe = build(&scratch, "asan", EXAMPLE, OptLevel::O0, &["-fsanitize=address"]);
        assert_eq!(stdout(&run_with(&exe, None)), EXAMPLE_OUT, "AddressSanitizer");
    }
}

/// A name given a new value after its old one moved on, parts moved on one path only, early returns.
#[test]
fn the_awkward_cases_free_every_block_once() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("edges");
    let exe = build(&scratch, "edges", EDGES, OptLevel::O2, &[]);
    for stress in [None, Some("7")] {
        assert_eq!(stdout(&run_with(&exe, stress)), EDGES_OUT, "stress {stress:?}");
    }
    if can_sanitize(&scratch) {
        let exe = build(&scratch, "edges-asan", EDGES, OptLevel::O0, &["-fsanitize=address"]);
        assert_eq!(stdout(&run_with(&exe, None)), EDGES_OUT, "AddressSanitizer");
    }
}

/// As in Rust and the interpreter, an assignment evaluates its value before the place it goes to.
#[test]
fn the_value_is_evaluated_before_the_place() {
    if !have_cc() {
        return;
    }
    let source = "@tier(low)\nfn say(n: int) int {\n    println(n)\n    return 0\n}\n\n@tier(low)\nfn run(xs: List<int>) void {\n    xs[say(1)] = say(2)\n    xs[say(3)] += say(4)\n}\n\nfn main() void {\n    let xs: List<int> = List.new()\n    xs.push(1)\n    run(xs)\n}\n";
    let scratch = Scratch::new("order");
    let exe = build(&scratch, "order", source, OptLevel::O0, &[]);
    assert_eq!(stdout(&run_with(&exe, None)), "2\n1\n4\n3\n");
}

/// A `Unique` given away in the index is still there for the value, which is read first.
#[test]
fn a_value_read_before_its_block_is_given_away_is_fine() {
    if !have_cc() {
        return;
    }
    let source = "@tier(low)\nfn eat(p: Unique<int>) int {\n    return *p\n}\n\n@tier(low)\nfn run(xs: List<int>) void {\n    let p = Unique.new(0)\n    xs[eat(p)] = *p\n    println(xs[0])\n}\n\nfn main() void {\n    let xs: List<int> = List.new()\n    xs.push(1)\n    run(xs)\n}\n";
    let scratch = Scratch::new("late");
    let exe = build(&scratch, "late", source, OptLevel::O0, &[]);
    assert_eq!(stdout(&run_with(&exe, None)), "0\n");
}

// -- Helpers -------------------------------------------------------------------------------------------------------------

fn have_cc() -> bool {
    match driver::find_compiler(None) {
        Ok(_) => true,
        Err(e) => {
            if std::env::var_os("UBEL_REQUIRE_CC").is_some() {
                panic!("UBEL_REQUIRE_CC is set but no clang is usable: {e}");
            }
            eprintln!("skipped: no usable clang ({e})");
            false
        }
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ubel-low-owned-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("tmp")).expect("a scratch directory");
        Scratch(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compiles_and_runs(scratch: &Scratch, flag: &str) -> bool {
    let Ok(cc) = driver::find_compiler(None) else { return false };
    let c = scratch.path("probe.c");
    let exe = scratch.path("probe.bin");
    fs::write(&c, "#include <stdio.h>\nint main(void) { printf(\"ok\"); return 0; }\n").unwrap();
    let built = Command::new(&cc.path).arg(flag).arg(&c).arg("-o").arg(&exe).output().map(|o| o.status.success()).unwrap_or(false);
    built && Command::new(&exe).output().map(|o| o.status.success() && o.stdout == b"ok").unwrap_or(false)
}

fn can_run_32_bit(scratch: &Scratch) -> bool {
    compiles_and_runs(scratch, "-m32")
}

fn can_sanitize(scratch: &Scratch) -> bool {
    compiles_and_runs(scratch, "-fsanitize=address")
}

fn build(scratch: &Scratch, name: &str, source: &str, opt: OptLevel, flags: &[&str]) -> PathBuf {
    let mut o = BuildOptions::new(scratch.path(name));
    o.tmp_base = Some(scratch.path("tmp"));
    o.opt = opt;
    o.extra_flags = flags.iter().map(|s| s.to_string()).collect();
    driver::build(source, &o).unwrap_or_else(|e| panic!("{name}: build failed: {e}")).output
}

fn run_with(exe: &PathBuf, stress: Option<&str>) -> Output {
    let mut cmd = Command::new(exe);
    cmd.env("UBEL_CHECK_LEAKS", "1").env("ASAN_OPTIONS", "detect_stack_use_after_return=0");
    if let Some(n) = stress {
        cmd.env("UBEL_GC_STRESS", n);
    }
    cmd.output().expect("the program runs")
}

fn stdout(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}
