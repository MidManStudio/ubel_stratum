//! `Unique<T>` natively (D32, slice S3b2; provisional, docs/LOW_DESIGN.md). A `Unique` is one malloc'd block owned by a
//! LOW local or parameter; a one-byte drop flag says whether the variable still owns it, and the block is freed at every
//! exit of the owner's scope. What this slice refuses is what could free a block twice or leave one behind: a `Unique` in
//! a struct or enum, in a closure, moved inside an `if`/`match`/`unsafe` that gives a value, or borrowed by `&`. The IR
//! and refusal tests need no C compiler; the build-and-run tests need one (skipped without, like build.rs;
//! `UBEL_REQUIRE_CC=1` makes that a failure). Every run sets `UBEL_CHECK_LEAKS`, so a block still live at exit fails.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use ubel_llvm::driver::{self, BuildOptions, OptLevel};

const MAIN: &str = "\nfn main() void {\n    println(run())\n}\n";
const EAT: &str = "@tier(low)\nfn eat(p: Unique<int>) int {\n    return *p\n}\n";
const POINT: &str = "struct P {\n    x: int\n    y: int\n}\n";

/// A LOW `run() int` with the given body, after `EAT` and `POINT`.
fn program(body: &str) -> String {
    format!("{POINT}\n{EAT}\n@tier(low)\nfn run() int {{\n{body}\n}}\n{MAIN}")
}

fn ir_for(source: &str) -> String {
    ubel_llvm::compile(source).unwrap_or_else(|e| panic!("this program should compile: {e}"))
}

fn refused(source: &str, words: &str) {
    let msg = match ubel_llvm::compile(source) {
        Ok(_) => panic!("this program should be refused:\n{source}"),
        Err(e) => e.to_string(),
    };
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains(words), "expected `{words}` in: {msg}");
}

// -- The shape of the IR -----------------------------------------------------------------------------------------------

#[test]
fn a_unique_is_a_malloc_block_that_is_freed() {
    let ir = ir_for(&program("    let p = Unique.new(5)\n    return *p"));
    assert!(ir.contains("call ptr @ubel_unique_new(i64 8)"), "{ir}");
    assert!(ir.contains("call void @ubel_unique_free(ptr "), "{ir}");
    assert_eq!(ir.matches("declare ptr  @ubel_unique_new(i64)").count(), 1, "declared once");
}

#[test]
fn code_without_a_unique_does_not_mention_the_runtime_functions() {
    let ir = ir_for(&format!("{POINT}\n@tier(low)\nfn run() int {{\n    let p = P {{ x = 1, y = 2 }}\n    return p.x\n}}\n{MAIN}"));
    assert!(!ir.contains("ubel_unique"), "{ir}");
}

#[test]
fn a_block_holds_exactly_the_bytes_of_its_value() {
    let ir = ir_for(&program("    let a: Unique<u8> = Unique.new(1)\n    let b = Unique.new(true)\n    let c: Unique<u16> = Unique.new(2)\n    let d: Unique<u32> = Unique.new(3)\n    return 0"));
    assert_eq!(ir.matches("@ubel_unique_new(i64 1)").count(), 2, "a u8 and a bool: {ir}");
    assert!(ir.contains("@ubel_unique_new(i64 2)"), "{ir}");
    assert!(ir.contains("@ubel_unique_new(i64 4)"), "{ir}");
}

#[test]
fn a_block_for_a_struct_has_the_size_of_the_struct() {
    let ir = ir_for(&program("    let p = Unique.new(P { x = 1, y = 2 })\n    return p.x"));
    // The size handed to the allocator is the struct's own (the copy into the block asks for it too).
    let size = ir.lines().find_map(|l| l.split("call ptr @ubel_unique_new(i64 ").nth(1)).map(|r| r.trim_end_matches(')')).expect("a block is allocated");
    assert!(ir.contains(&format!("{size} = call i64 @ubel_sz.P()")), "{size}: {ir}");
}

// -- Refusals ----------------------------------------------------------------------------------------------------------

#[test]
fn a_unique_in_a_struct_field_or_an_enum_payload_is_refused() {
    refused(&format!("struct H {{\n    u: Unique<int>\n}}\n@tier(low)\nfn run() int {{\n    return 0\n}}\n{MAIN}"), "a `Unique` struct field");
    refused(&format!("enum E {{\n    A(Unique<int>)\n}}\n@tier(low)\nfn run() int {{\n    return 0\n}}\n{MAIN}"), "a `Unique` enum payload");
}

#[test]
fn a_unique_holds_numbers_bool_and_structs_of_them_only() {
    refused(&format!("struct S {{\n    name: string\n}}\n@tier(low)\nfn run() int {{\n    let p = Unique.new(S {{ name = \"a\" }})\n    return 0\n}}\n{MAIN}"), "a `Unique` of this type");
    refused(&program("    let p = Unique.new(1)\n    let q = Unique.new(p)\n    return 0"), "a `Unique` of this type");
    refused(&format!("struct S {{\n    n: int\n    name: string\n}}\n@tier(low)\nfn run() int {{\n    let p = Unique.new(S {{ n = 1, name = \"a\" }})\n    return 0\n}}\n{MAIN}"), "a `Unique` of this type");
}

#[test]
fn deref_and_get_of_a_struct_that_is_not_copy_are_refused() {
    refused(&program("    let p = Unique.new(P { x = 1, y = 2 })\n    let q = *p\n    return q.x"), "of a struct that is not `@copy`");
    refused(&program("    let p = Unique.new(P { x = 1, y = 2 })\n    let q = p.get()\n    return q.x"), "of a struct that is not `@copy`");
}

#[test]
fn a_unique_is_not_printed() {
    refused(&program("    let p = Unique.new(1)\n    println(p)\n    return 0"), "printing a `Unique`");
}

#[test]
fn a_unique_parameter_outside_low_is_refused() {
    refused("fn keep(p: Unique<int>) void {\n}\nfn main() void {\n}\n", "outside a `@tier(low)` function");
}

#[test]
fn a_closure_cannot_capture_take_or_give_back_a_unique() {
    refused(&program("    let p = Unique.new(1)\n    let f = fn() p.get()\n    return f()"), "capturing the `Unique` `p` in a closure");
    refused(&program("    let p = Unique.new(P { x = 1, y = 2 })\n    let f = fn() p.x\n    return f()"), "capturing the `Unique` `p` in a closure");
    refused(&program("    let p = Unique.new(1)\n    let f = fn() *p\n    return f()"), "capturing the `Unique` `p` in a closure");
    refused(&program("    let f = fn(q: Unique<int>) 1\n    return 0"), "a `Unique` parameter of a closure");
    refused(&program("    let f = fn(k: int) Unique.new(k)\n    return 0"), "inside a closure");
    let gives = "    let f = fn(k: int) mk(k)\n    return 0";
    refused(&format!("@tier(low)\nfn mk(k: int) Unique<int> {{\n    return Unique.new(k)\n}}\n{}", program(gives)), "a closure that gives back a `Unique`");
}

#[test]
fn a_unique_is_not_part_of_a_function_type() {
    refused(&format!("@tier(low)\nfn run(f: fn(Unique<int>) int) int {{\n    return 0\n}}\nfn main() void {{\n}}\n"), "a `Unique` in a function type");
}

#[test]
fn a_move_inside_a_branch_that_gives_a_value_is_refused() {
    let words = "moving a `Unique` inside an `if`, `match` or `unsafe`";
    refused(&program("    let p = Unique.new(1)\n    let x = if true { eat(p) } else { 0 }\n    return x"), words);
    refused(&program("    let p = Unique.new(1)\n    let x = if true { p.take() } else { 0 }\n    return x"), words);
    refused(&program("    let p = Unique.new(1)\n    let x = unsafe { eat(p) }\n    return x"), words);
    let by_enum = "    let p = Unique.new(1)\n    let x = match B.Yes {\n        B.Yes => eat(p),\n        B.No => 0\n    }\n    return x";
    refused(&format!("enum B {{\n    Yes\n    No\n}}\n{}", program(by_enum)), words);
}

#[test]
fn a_statement_branch_may_move_a_unique() {
    ir_for(&program("    let p = Unique.new(1)\n    if true {\n        let x = eat(p)\n    }\n    return 0"));
}

#[test]
fn a_reference_to_a_unique_is_refused() {
    refused(&format!("@tier(low)\nfn peek(p: &Unique<int>) int {{\n    return 0\n}}\n@tier(low)\nfn run() int {{\n    let p = Unique.new(1)\n    return peek(&p)\n}}\n{MAIN}"), "references to anything but a struct");
}

// -- Build and run -----------------------------------------------------------------------------------------------------

const EXAMPLE: &str = include_str!("../examples/65_low_unique.ubl");
const EXAMPLE_OUT: &str = "5\n10\n200\nfalse\n4.5\n17\n70\n11\n78\n100\n78\n6\n2.5\ntrue\n42\n32\n100\n5\n3\n4\n5\n109\n9\n11\n51\n7\n15\n10\n105\n3\n532\n547\n12\n";

#[test]
fn the_example_runs_natively_and_leaves_no_block_behind() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("example");
    for (opt, name) in [(OptLevel::O0, "u0"), (OptLevel::O2, "u2")] {
        let exe = build(&scratch, name, EXAMPLE, opt, &[]);
        assert_eq!(stdout(&run(&exe)), EXAMPLE_OUT, "{name}");
    }
    if can_run_32_bit(&scratch) {
        let exe = build(&scratch, "u32", EXAMPLE, OptLevel::O0, &["-m32"]);
        assert_eq!(stdout(&run(&exe)), EXAMPLE_OUT, "32 bits");
    }
}

/// A move that sema does not see stops the program, so a block is never used after it was given away.
#[test]
fn a_block_that_was_given_away_is_never_read() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("moved");
    // Sema follows Rust's order, the value before the index of the place it goes to, and accepts this. The native build
    // evaluates the index first, so `*p` is read after `eat` took the block, and only the test on the flag stops it.
    // Once the native order is fixed this is a valid program, and this test has to change with it.
    let late = format!("{EAT}\n@tier(low)\nfn run(xs: List<int>) int {{\n    let p = Unique.new(0)\n    xs[eat(p)] = *p\n    return 0\n}}\nfn main() void {{\n    let xs: List<int> = List.new()\n    xs.push(1)\n    println(run(xs))\n}}\n");
    let exe = build(&scratch, "late", &late, OptLevel::O0, &[]);
    let out = run(&exe);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("after it was moved"), "{out:?}");
}

/// Writing to, or through, a name that gave its block away does not build (S4a).
#[test]
fn writing_to_a_block_that_was_given_away_does_not_build() {
    let cases = [
        ("set", "    let p = Unique.new(1)\n    p.set(eat(p))\n    return 0"),
        ("deref", "    let p = Unique.new(1)\n    deref p = eat(p)\n    return 0"),
        ("compound", "    let p = Unique.new(1)\n    deref p += eat(p)\n    return 0"),
        ("field", "    let s = Unique.new(P { x = 1, y = 2 })\n    s.x = take_it(s)\n    return 0"),
    ];
    for (name, body) in cases {
        let source = format!("{POINT}\n{EAT}\n@tier(low)\nfn take_it(p: Unique<P>) int {{\n    return p.y\n}}\n@tier(low)\nfn run() int {{\n{body}\n}}\n{MAIN}");
        let msg = match ubel_llvm::compile(&source) {
            Ok(_) => panic!("{name}: this should not build"),
            Err(e) => e.to_string(),
        };
        assert!(msg.contains("after it was already moved"), "{name}: {msg}");
    }
}

#[test]
fn a_short_declaration_owns_its_block_too() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("short");
    let source = program("    z := Unique.new(12)\n    z = Unique.new(13)\n    return *z");
    let exe = build(&scratch, "short", &source, OptLevel::O2, &[]);
    assert_eq!(stdout(&run(&exe)), "13\n");
    // A `:=` statement is a `let`; as the whole body of a `match` arm it is a different form, which owns its block too.
    let arm = "enum E {\n    A\n    B\n}\n@tier(low)\nfn run(e: E) int {\n    match e {\n        E.A => w := Unique.new(1),\n        E.B => w := Unique.new(2),\n    }\n    return 3\n}\nfn main() void {\n    println(run(E.A))\n}\n";
    let exe = build(&scratch, "shortarm", arm, OptLevel::O0, &[]);
    assert_eq!(stdout(&run(&exe)), "3\n");
}

#[test]
fn a_bare_return_in_a_void_function_frees_what_it_holds() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("voidret");
    let source = "@tier(low)\nfn early(n: int) void {\n    let p = Unique.new(n)\n    if n == 0 {\n        return\n    }\n    println(*p)\n}\nfn main() void {\n    early(0)\n    early(7)\n}\n";
    let exe = build(&scratch, "voidret", source, OptLevel::O0, &[]);
    assert_eq!(stdout(&run(&exe)), "7\n");
}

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
    fn new(tag: &str) -> Scratch {
        let p = std::env::temp_dir().join(format!("ubel-lowunique-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("tmp")).unwrap();
        Scratch(p)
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

fn can_run_32_bit(scratch: &Scratch) -> bool {
    let Ok(cc) = driver::find_compiler(None) else { return false };
    let c = scratch.path("probe.c");
    let exe = scratch.path("probe32");
    fs::write(&c, "#include <stdio.h>\nint main(void) { printf(\"ok\"); return 0; }\n").unwrap();
    let built = Command::new(&cc.path).arg("-m32").arg(&c).arg("-o").arg(&exe).output().map(|o| o.status.success()).unwrap_or(false);
    built && Command::new(&exe).output().map(|o| o.status.success() && o.stdout == b"ok").unwrap_or(false)
}

fn build(scratch: &Scratch, name: &str, source: &str, opt: OptLevel, flags: &[&str]) -> PathBuf {
    let mut o = BuildOptions::new(scratch.path(name));
    o.tmp_base = Some(scratch.path("tmp"));
    o.opt = opt;
    o.extra_flags = flags.iter().map(|s| s.to_string()).collect();
    driver::build(source, &o).unwrap_or_else(|e| panic!("{name}: build failed: {e}")).output
}

fn run(exe: &PathBuf) -> Output {
    Command::new(exe).env("UBEL_CHECK_LEAKS", "1").output().unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()))
}

fn stdout(o: &Output) -> String {
    assert!(o.status.success(), "the program failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}
