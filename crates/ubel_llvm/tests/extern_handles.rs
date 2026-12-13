//! `extern type` as an opaque handle (docs/FFI_DESIGN.md, decisions D21 and D22, step 5). A handle is an unsigned
//! integer as wide as a pointer: it may live in a local, a parameter, a result, a struct field and a list; `==` and
//! `!=` compare addresses; `as` crosses to an integer and back in both directions; a handle that is not optional is
//! never NULL, so a NULL result from C and a cast of 0 stop the program. What stays refused is pinned here too (a
//! struct literal, printing, an optional handle), each by the words that tell it apart from the other refusals.
//! The IR tests need no C compiler; the build-and-run tests need one (skipped without, like build.rs;
//! `UBEL_REQUIRE_CC=1` makes that a failure).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ubel_llvm::driver::{self, BuildOptions, OptLevel};
use ubel_llvm::target::Target;

const T32: Target = Target { ptr_bits: 32, long_bits: 32 };
const T64: Target = Target { ptr_bits: 64, long_bits: 64 };

const EXTERNS: &str = "extern type Counter\nextern fn c_new(start: i64) Counter\nextern fn c_get(c: Counter) i64\nextern fn c_free(c: Counter)";

/// The LOW functions that make and read a handle: an extern call is LOW-only (docs/FFI_DESIGN.md, D31), the other tiers
/// hold the handle as a plain value and call these.
const WRAP: &str = "@tier(low)\nfn new_counter(start: i64) Counter {\n    return unsafe { c_new(start) }\n}\n\n@tier(low)\nfn counter_get(c: Counter) i64 {\n    return unsafe { c_get(c) }\n}";

fn program(externs: &str, body: &str) -> String {
    format!("{externs}\n\n@tier(low)\nfn main() void {{\n{body}\n}}\n")
}

/// `externs`, the LOW wrappers and a HIGH `main` holding `body`.
fn program_high(externs: &str, body: &str) -> String {
    format!("{externs}\n\n{WRAP}\n\nfn main() void {{\n{body}\n}}\n")
}

fn ir_for(source: &str, target: &Target) -> String {
    ubel_llvm::compile_for(source, target).unwrap_or_else(|e| panic!("this program should compile: {e}"))
}

fn ir(source: &str) -> String {
    ir_for(source, &T64)
}

fn refusal(source: &str) -> String {
    match ubel_llvm::compile(source) {
        Ok(_) => panic!("this program should be refused"),
        Err(e) => e.to_string(),
    }
}

/// A refusal by the native backend: it says "not supported yet" and the words that tell this refusal apart.
fn not_supported(source: &str, words: &str) {
    let msg = refusal(source);
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains(words), "expected `{words}` in: {msg}");
}

// -- The lowering ------------------------------------------------------------------------------------------------

#[test]
fn a_handle_is_an_integer_as_wide_as_a_pointer() {
    let src = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    unsafe { c_free(c) }");
    let wide = ir_for(&src, &T64);
    assert!(wide.contains("declare i64 @c_new(i64)"), "{wide}");
    assert!(wide.contains("declare void @c_free(i64)"), "{wide}");
    let narrow = ir_for(&src, &T32);
    assert!(narrow.contains("declare i32 @c_new(i64)"), "{narrow}");
    assert!(narrow.contains("declare void @c_free(i32)"), "{narrow}");
}

#[test]
fn a_handle_result_is_checked_for_null_and_a_scalar_result_or_a_parameter_is_not() {
    let src = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    let n = unsafe { c_get(c) }\n    unsafe { c_free(c) }\n    println(n)");
    let out = ir(&src);
    assert_eq!(out.matches("returned NULL, but its result type `Counter` is not optional").count(), 1, "{out}");
    assert_eq!(out.matches("call void @ubel_panic(").count(), 1, "only the handle result is checked: {out}");
    assert!(out.contains("icmp eq i64 %t1, 0"), "{out}");
}

#[test]
fn a_cast_to_a_handle_is_checked_and_a_cast_to_an_integer_is_not() {
    let to_int = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    let n = c as usize\n    println(n)");
    let out = ir(&to_int);
    assert!(!out.contains("cannot be NULL"), "a handle read as an integer needs no check: {out}");
    let to_handle = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    let n = c as usize\n    let back = n as Counter\n    println(back == c)");
    let out = ir(&to_handle);
    assert!(out.contains("cannot be NULL"), "{out}");
    let narrow = ir_for(&to_handle, &T32);
    assert!(narrow.contains("cannot be NULL"), "{narrow}");
}

#[test]
fn a_handle_is_unsigned_so_it_widens_by_zero_extension() {
    let src = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    let wide = c as i64\n    println(wide)");
    let narrow = ir_for(&src, &T32);
    assert!(narrow.contains("zext i32"), "{narrow}");
    assert!(!narrow.contains("sext i32"), "{narrow}");
}

#[test]
fn handles_live_in_fields_lists_parameters_results_and_closures() {
    let src = format!(
        "{EXTERNS}\n\n{WRAP}\n\nstruct Pair {{\n    left: Counter\n    right: Counter\n    tag: int\n}}\n\n\
         fn make(n: i64) Counter {{\n    return new_counter(n)\n}}\n\n\
         fn pick(p: Pair, second: bool) Counter {{\n    if second {{\n        return p.right\n    }}\n    return p.left\n}}\n\n\
         fn main() void {{\n    let p = Pair {{ left = make(1), right = make(2), tag = 0 }}\n\
         \x20   let hs: List<Counter> = List.new()\n    hs.push(pick(p, true))\n    hs.push(pick(p, false))\n\
         \x20   let show = fn(c: Counter) {{\n        return counter_get(c)\n    }}\n\
         \x20   println(show(hs[0]), show(hs[1]), hs[0] == p.right, hs[1] != p.right)\n}}\n"
    );
    let out = ir(&src);
    assert_eq!(out.matches("returned NULL, but its result type `Counter` is not optional").count(), 1, "one call, in `new_counter`: {out}");
}

#[test]
fn a_handle_crosses_tiers_and_a_closure_can_return_one() {
    let mid = format!("{EXTERNS}\n\n{WRAP}\n\n@tier(mid)\nfn run() i64 {{\n    with arena(256) {{\n        let c = new_counter(7)\n        return counter_get(c)\n    }}\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    let out = ir(&mid);
    assert!(out.contains("call i64 @c_get(i64 "), "{out}");
    // The result type of the closure is sema's: the handle, as the integer it lowers to.
    let closure = program_high(EXTERNS, "    let make = fn(n: i64) {\n        return new_counter(n)\n    }\n    let c = make(5)\n    println(counter_get(c))");
    let out = ir(&closure);
    assert_eq!(out.matches("returned NULL, but its result type `Counter` is not optional").count(), 1, "{out}");
}

// -- What stays refused ---------------------------------------------------------------------------------------------

#[test]
fn a_struct_literal_of_an_extern_type_is_refused() {
    not_supported(&program("extern type Counter", "    let c = Counter {}\n    println(1)"), "building a value of an extern type");
}

#[test]
fn printing_a_handle_is_refused_directly_in_a_string_and_in_a_list() {
    for body in [
        "    let c = new_counter(1)\n    println(c)",
        "    let c = new_counter(1)\n    println($\"at {c}\")",
        "    let c = new_counter(1)\n    let s = $\"at {c}\"\n    println(s)",
        "    let c = new_counter(1)\n    let hs: List<Counter> = List.new()\n    hs.push(c)\n    println(hs)",
    ] {
        not_supported(&program_high(EXTERNS, body), "printing a handle");
    }
}

#[test]
fn printing_a_handle_is_refused_in_a_low_function_and_inside_with_arena() {
    let low = format!("{EXTERNS}\n\n{WRAP}\n\n@tier(low)\nfn show(c: Counter) void {{\n    println(c)\n}}\n\nfn main() void {{\n    let c = new_counter(1)\n    show(c)\n}}\n");
    not_supported(&low, "printing a handle");
    let mid = format!("{EXTERNS}\n\n{WRAP}\n\n@tier(mid)\nfn run() void {{\n    with arena(256) {{\n        let c = new_counter(1)\n        println(c)\n    }}\n}}\n\nfn main() void {{\n    run()\n}}\n");
    not_supported(&mid, "printing a handle");
}

#[test]
fn an_address_prints_through_an_explicit_cast() {
    let out = ir(&program(EXTERNS, "    let c = unsafe { c_new(1) }\n    println(c as usize)"));
    assert!(out.contains("@ubel_print_u64("), "{out}");
}

#[test]
fn an_optional_handle_is_refused_wherever_it_is_written_or_inferred() {
    let parameter = "extern type Counter\n\nfn show(c: Counter?) void {\n    println(1)\n}\n\nfn main() void {\n    show(null)\n}\n";
    not_supported(parameter, "an optional handle");
    let local = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    let m: Counter? = c\n    println(1)");
    not_supported(&local, "an optional handle");
    let result = "extern type Counter\n\nfn find() Counter? {\n    return null\n}\n\nfn main() void {\n    println(1)\n}\n";
    not_supported(result, "an optional handle");
    let field = "extern type Counter\n\nstruct S {\n    c: Counter?\n    n: int\n}\n\nfn main() void {\n    println(1)\n}\n";
    not_supported(field, "an optional handle");
    // `pop` on a list of handles gives `Counter?` without the program writing it.
    let popped = program_high(EXTERNS, "    let c = new_counter(1)\n    let hs: List<Counter> = List.new()\n    hs.push(c)\n    let x = hs.pop()\n    println(1)");
    not_supported(&popped, "an optional handle");
}

#[test]
fn an_attribute_on_an_extern_type_is_refused() {
    // The parser keeps a user attribute next to its own marker; the emitter refuses it rather than ignore it.
    not_supported("@link_name(\"x\")\nextern type Counter\n\nfn main() void {\n    println(1)\n}\n", "attributes on an extern type");
}

// -- Sema keeps the types apart (the emitter sees them all as integers) ---------------------------------------------------------

#[test]
fn two_handle_types_do_not_mix_and_an_integer_is_not_a_handle_without_a_cast() {
    let two = "extern type Counter\nextern type Other\nextern fn c_new(start: i64) Counter\nextern fn o_use(o: Other)\n\n\
               @tier(low)\nfn main() void {\n    let c = unsafe { c_new(1) }\n    unsafe { o_use(c) }\n}\n";
    assert!(refusal(two).contains("type mismatch"), "{}", refusal(two));
    let plain_int = program(EXTERNS, "    let n = unsafe { c_get(5) }\n    println(n)");
    assert!(refusal(&plain_int).contains("type mismatch"), "{}", refusal(&plain_int));
    let sum = program(EXTERNS, "    let c = unsafe { c_new(1) }\n    let d = c + 1\n    println(1)");
    assert!(refusal(&sum).contains("cannot apply `+`"), "{}", refusal(&sum));
}

// -- Build and run ---------------------------------------------------------------------------------------------------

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
        let p = std::env::temp_dir().join(format!("ubel-handle-{}-{tag}", std::process::id()));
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

/// Can this machine build and run a 32-bit program? Not every one can.
fn can_run_32_bit(scratch: &Scratch) -> bool {
    let Ok(cc) = driver::find_compiler(None) else { return false };
    let c = scratch.path("probe.c");
    let exe = scratch.path("probe32");
    fs::write(&c, "#include <stdio.h>\nint main(void) { printf(\"ok\"); return 0; }\n").unwrap();
    let built = Command::new(&cc.path).arg("-m32").arg(&c).arg("-o").arg(&exe).output().map(|o| o.status.success()).unwrap_or(false);
    built && Command::new(&exe).output().map(|o| o.status.success() && o.stdout == b"ok").unwrap_or(false)
}

fn c_object(scratch: &Scratch, flags: &[&str], code: &str) -> PathBuf {
    let cc = driver::find_compiler(None).expect("a compiler");
    let c = scratch.path("helper.c");
    let o = scratch.path(if flags.is_empty() { "helper.o" } else { "helper32.o" });
    fs::write(&c, code).unwrap();
    let st = Command::new(&cc.path).args(flags).arg("-c").arg(&c).arg("-o").arg(&o).status().expect("run the C compiler");
    assert!(st.success(), "the C helper must compile");
    o
}

/// Build `source` with the C object and run it; the output is returned whatever the exit status.
fn build_and_run(scratch: &Scratch, name: &str, source: &str, flags: &[&str], object: &Path) -> Output {
    let mut o = BuildOptions::new(scratch.path(name));
    o.tmp_base = Some(scratch.path("tmp"));
    o.opt = OptLevel::O0;
    o.extra_flags = flags.iter().map(|s| s.to_string()).chain(std::iter::once(object.display().to_string())).collect();
    let built = driver::build(source, &o).unwrap_or_else(|e| panic!("{name}: build failed: {e}"));
    Command::new(&built.output).output().unwrap_or_else(|e| panic!("cannot run {}: {e}", built.output.display()))
}

const COUNTER_C: &str = "#include <stdlib.h>\n\
    typedef struct Counter { long long n; } Counter;\n\
    Counter *c_new(long long start) { Counter *c = (Counter *)malloc(sizeof *c); c->n = start; return c; }\n\
    long long c_get(const Counter *c) { return c->n; }\n\
    void c_free(Counter *c) { free(c); }\n\
    Counter *c_none(void) { return 0; }\n";

const EXTERNS_RUN: &str = "extern type Counter\nextern fn c_new(start: i64) Counter\nextern fn c_get(c: Counter) i64\nextern fn c_free(c: Counter)\nextern fn c_none() Counter";

const ROUND_TRIP: &str = "    unsafe {\n        let a = c_new(40)\n        let b = c_new(2)\n        let n = a as usize\n        let back = n as Counter\n\
                          \x20       println(back == a, back == b, c_get(back) + c_get(b))\n        c_free(a)\n        c_free(b)\n    }";

#[test]
fn a_handle_goes_to_c_and_back_and_a_cast_round_trips() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("trip");
    let obj = c_object(&scratch, &[], COUNTER_C);
    let out = build_and_run(&scratch, "trip", &program(EXTERNS_RUN, ROUND_TRIP), &[], &obj);
    assert!(out.status.success(), "{:?}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "true false 42\n");
}

#[test]
fn a_handle_goes_to_c_and_back_at_32_bits_too() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("trip32");
    if !can_run_32_bit(&scratch) {
        eprintln!("skipped: this machine cannot build and run a 32-bit program");
        return;
    }
    let obj = c_object(&scratch, &["-m32"], COUNTER_C);
    let out = build_and_run(&scratch, "trip32", &program(EXTERNS_RUN, ROUND_TRIP), &["-m32"], &obj);
    assert!(out.status.success(), "{:?}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "true false 42\n");
}

#[test]
fn a_null_result_stops_the_program() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("null");
    let obj = c_object(&scratch, &[], COUNTER_C);
    let src = program(EXTERNS_RUN, "    println(\"before\")\n    let c = unsafe { c_none() }\n    println(\"after\")");
    let out = build_and_run(&scratch, "null", &src, &[], &obj);
    assert_eq!(out.status.code(), Some(1), "{:?}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "before\n");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("the extern fn `c_none` returned NULL, but its result type `Counter` is not optional"), "{err}");
}

#[test]
fn casting_zero_to_a_handle_stops_the_program() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("zero");
    let obj = c_object(&scratch, &[], COUNTER_C);
    let src = program(EXTERNS_RUN, "    println(\"before\")\n    let z = 0\n    let h = z as Counter\n    println(\"after\")");
    let out = build_and_run(&scratch, "zero", &src, &[], &obj);
    assert_eq!(out.status.code(), Some(1), "{:?}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "before\n");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("a handle that is not optional cannot be NULL"), "{err}");
}
