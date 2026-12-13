//! Native compilation of `extern fn` (docs/FFI_DESIGN.md, step 3): the declaration, the call, the extension
//! attributes of narrow integers, `@link_name`, the reserved names, and `unsafe { }` as a statement and as an
//! expression. The IR tests need no C compiler; the build-and-run tests need one (skipped without, like build.rs;
//! `UBEL_REQUIRE_CC=1` makes that a failure). The programs run here have externs, so the interpreter cannot give
//! the expected output: it is written in the tests, from what the C functions do.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ubel_llvm::driver::{self, BuildOptions, OptLevel};

fn ir(source: &str) -> String {
    ubel_llvm::compile(source).unwrap_or_else(|e| panic!("this program should compile: {e}"))
}

fn refusal(source: &str) -> String {
    match ubel_llvm::compile(source) {
        Ok(_) => panic!("this program should be refused"),
        Err(e) => e.to_string(),
    }
}

/// A program with `externs` first and a `main` holding `body`.
fn program(externs: &str, body: &str) -> String {
    format!("{externs}\n\n@tier(low)\nfn main() void {{\n{body}\n}}\n")
}

// -- The declaration and the call -------------------------------------------------------------------------------

#[test]
fn a_scalar_extern_is_declared_and_called_by_its_own_name() {
    let out = ir(&program("extern fn labs(x: i64) i64", "    let v = unsafe { labs(-3) }\n    println(v)"));
    assert!(out.contains("declare i64 @labs(i64)"), "{out}");
    assert!(out.contains("call i64 @labs(i64 "), "{out}");
    assert!(!out.contains("@ubel_labs"), "an extern is not emitted as a Ubel function: {out}");
}

#[test]
fn narrow_integers_and_bool_carry_extension_attributes_at_the_declaration_and_at_the_call() {
    let externs = "extern fn c_i8(x: i8) i8\nextern fn c_u8(x: u8) u8\nextern fn c_i16(x: i16) i16\nextern fn c_u16(x: u16) u16\n\
                   extern fn c_bool(b: bool) bool\nextern fn c_i32(x: i32) i32\nextern fn c_u32(x: u32) u32\n\
                   extern fn c_f32(x: f32) f32\nextern fn c_f64(x: f64) f64";
    let body = "    unsafe {\n        println(c_i8(-5))\n        println(c_u8(200))\n        println(c_i16(-300))\n        println(c_u16(60000))\n\
                \x20       println(c_bool(true))\n        println(c_i32(1))\n        println(c_u32(2))\n\
                \x20       println(c_f32(1.5 as f32))\n        println(c_f64(2.5 as f64))\n    }";
    let out = ir(&program(externs, body));
    for decl in [
        "declare signext i8 @c_i8(i8 signext)",
        "declare zeroext i8 @c_u8(i8 zeroext)",
        "declare signext i16 @c_i16(i16 signext)",
        "declare zeroext i16 @c_u16(i16 zeroext)",
        "declare zeroext i1 @c_bool(i1 zeroext)",
        "declare i32 @c_i32(i32)",
        "declare i32 @c_u32(i32)",
        "declare float @c_f32(float)",
        "declare double @c_f64(double)",
    ] {
        assert!(out.contains(decl), "missing `{decl}` in:\n{out}");
    }
    for call in [
        "call signext i8 @c_i8(i8 signext ",
        "call zeroext i8 @c_u8(i8 zeroext ",
        "call signext i16 @c_i16(i16 signext ",
        "call zeroext i16 @c_u16(i16 zeroext ",
        "call zeroext i1 @c_bool(i1 zeroext ",
        "call i32 @c_i32(i32 ",
        "call float @c_f32(float ",
        "call double @c_f64(double ",
    ] {
        assert!(out.contains(call), "missing `{call}` in:\n{out}");
    }
}

#[test]
fn a_void_result_and_the_float_and_double_spellings() {
    let externs = "extern fn srand(seed: u32) void\nextern fn sqrtf(x: float) float\nextern fn cbrt(x: double) double";
    let body = "    unsafe {\n        srand(7)\n        println(sqrtf(16.0 as float))\n        println(cbrt(27.0))\n    }";
    let out = ir(&program(externs, body));
    assert!(out.contains("declare void @srand(i32)"), "{out}");
    assert!(out.contains("call void @srand(i32 7)"), "{out}");
    assert!(out.contains("declare float @sqrtf(float)"), "{out}");
    assert!(out.contains("declare double @cbrt(double)"), "{out}");
}

#[test]
fn a_mid_function_and_a_closure_reach_an_extern_through_a_low_function() {
    // An extern is LOW, and so is every call of one (D31): the other tiers call a LOW function that makes the call.
    let src = "extern fn labs(x: i64) i64\n\n@tier(low)\nfn abs_low(x: i64) i64 {\n    return unsafe { labs(x) }\n}\n\n@tier(mid)\nfn in_mid() i64 {\n    return abs_low(-4)\n}\n\nfn main() void {\n    let f = fn(x: i64) abs_low(x)\n    println(in_mid(), f(-5))\n}\n";
    let out = ir(src);
    assert_eq!(out.matches("call i64 @labs(").count(), 1, "only the LOW function calls C: {out}");
    assert!(out.matches("call i64 @ubel_abs_low(").count() >= 2, "the MID function and the closure call the LOW one: {out}");
}

// -- Symbols: @link_name, sharing, the reserved names -------------------------------------------------------------

#[test]
fn link_name_gives_the_c_symbol_a_different_name() {
    let src = program(
        "@link_name(\"labs\")\nextern fn my_abs(x: i64) i64",
        "    let v = unsafe { my_abs(-3) }\n    println(v)",
    );
    let out = ir(&src);
    assert!(out.contains("declare i64 @labs(i64)"), "{out}");
    assert!(out.contains("call i64 @labs(i64 "), "{out}");
    assert!(!out.contains("@my_abs"), "{out}");
}

#[test]
fn two_externs_naming_one_symbol_with_one_signature_declare_it_once() {
    let src = program(
        "extern fn labs(x: i64) i64\n@link_name(\"labs\")\nextern fn also_labs(x: i64) i64",
        "    let a = unsafe { labs(-1) }\n    let b = unsafe { also_labs(-2) }\n    println(a, b)",
    );
    let out = ir(&src);
    assert_eq!(out.matches("declare i64 @labs(i64)").count(), 1, "{out}");
}

#[test]
fn two_externs_naming_one_symbol_with_different_signatures_are_refused() {
    let src = program(
        "extern fn labs(x: i64) i64\n@link_name(\"labs\")\nextern fn narrow(x: i32) i32",
        "    println(1)",
    );
    assert!(refusal(&src).contains("different signatures"));
}

#[test]
fn the_names_of_the_runtime_and_of_the_intrinsics_are_reserved() {
    let msg = refusal(&program("extern fn ubel_gc_alloc(n: i64) i64", "    println(1)"));
    assert!(msg.contains("reserved"), "{msg}");
    let msg = refusal(&program("@link_name(\"llvm.abs\")\nextern fn my_abs(x: i64) i64", "    println(1)"));
    assert!(msg.contains("reserved"), "{msg}");
}

#[test]
fn a_symbol_must_be_a_c_identifier_and_link_name_takes_one_string() {
    let msg = refusal(&program("@link_name(\"not valid\")\nextern fn f(x: i64) i64", "    println(1)"));
    assert!(msg.contains("not a C identifier"), "{msg}");
    let msg = refusal(&program("@link_name(\"1abc\")\nextern fn f(x: i64) i64", "    println(1)"));
    assert!(msg.contains("not a C identifier"), "{msg}");
    let msg = refusal(&program("@link_name(3)\nextern fn f(x: i64) i64", "    println(1)"));
    assert!(msg.contains("takes one string"), "{msg}");
}

// -- unsafe as a statement and as an expression -------------------------------------------------------------------

#[test]
fn unsafe_blocks_lower_as_a_statement_and_as_a_value() {
    let src = program(
        "extern fn labs(x: i64) i64",
        "    unsafe { println(labs(-1)) }\n    let a = unsafe {\n        let t = labs(-3)\n        t + 1\n    }\n    println(a)",
    );
    let out = ir(&src);
    assert_eq!(out.matches("call i64 @labs(").count(), 2, "{out}");
}

#[test]
fn an_unsafe_expression_that_gives_no_value_is_refused() {
    let msg = refusal(&program("extern fn labs(x: i64) i64", "    let a = unsafe {\n        let t = labs(-3)\n    }\n    println(1)"));
    assert!(msg.contains("does not end in an expression") || msg.contains("no value"), "{msg}");
}

#[test]
fn an_unsafe_statement_as_the_tail_of_a_value_function_is_refused() {
    // `ubel run` returns the value of such a tail; native code would fall off the end. Refuse the shape.
    let msg = refusal("fn three() int {\n    unsafe { 3 }\n}\n\nfn main() void {\n    println(three())\n}\n");
    assert!(msg.contains("as the last statement"), "{msg}");
}

#[test]
fn an_unsafe_statement_as_the_tail_of_a_void_function_is_fine() {
    let src = "fn show() void {\n    unsafe { println(3) }\n}\n\nfn main() void {\n    show()\n}\n";
    assert!(ubel_llvm::compile(src).is_ok());
}

#[test]
fn an_unsafe_expression_without_externs_builds_like_a_block() {
    let out = ir("fn main() void {\n    let a = unsafe { 1 + 2 }\n    println(a)\n}\n");
    assert!(out.contains("define"), "{out}");
}

#[test]
fn an_empty_link_name_is_not_a_c_identifier() {
    let msg = refusal(&program("@link_name(\"\")\nextern fn f(x: i64) i64", "    println(1)"));
    assert!(msg.contains("not a C identifier"), "{msg}");
}

#[test]
fn void_is_a_result_type_only() {
    let msg = refusal(&program("extern fn f(x: void) i64", "    println(1)"));
    assert!(msg.contains("`void` as a parameter type"), "{msg}");
}

#[test]
fn an_unsafe_expression_that_returns_before_its_value_is_refused() {
    let src = "fn f(x: int) int {\n    let a = unsafe {\n        return 5\n        x\n    }\n    return a\n}\n\nfn main() void {\n    println(f(1))\n}\n";
    assert!(refusal(src).contains("returns before its value"));
}

#[test]
fn a_closure_ending_in_an_unsafe_statement_gives_no_value_natively() {
    // Sema types such a closure as `void`; `ubel run` returns the value, so using it must be refused, not guessed.
    let src = program(
        "extern fn labs(x: i64) i64",
        "    let f = fn(x: i64) {\n        unsafe { labs(x) }\n    }\n    println(f(-1))",
    );
    assert!(refusal(&src).contains("no value"));
}

#[test]
fn an_unsafe_expression_works_inside_with_arena() {
    let src = "struct Pt {\n    x: int\n    y: int\n}\n\n@tier(mid)\nfn run() int {\n    with arena(256) {\n        let p = Pt { x = 1, y = 2 }\n        let a = unsafe { p.x + 1 }\n        return a\n    }\n}\n\nfn main() void {\n    println(run())\n}\n";
    assert!(ubel_llvm::compile(src).is_ok());
}

// -- Build and run ------------------------------------------------------------------------------------------------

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
        let p = std::env::temp_dir().join(format!("ubel-ffi-{}-{tag}", std::process::id()));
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

fn run(exe: &Path) -> std::process::Output {
    Command::new(exe).output().unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()))
}

/// Build `source` (linking `objects`) and return what the program printed.
fn build_and_run(scratch: &Scratch, name: &str, source: &str, objects: &[PathBuf]) -> String {
    let mut o = BuildOptions::new(scratch.path(name));
    o.tmp_base = Some(scratch.path("tmp"));
    o.opt = OptLevel::O0;
    o.extra_flags = objects.iter().map(|p| p.display().to_string()).collect();
    let built = driver::build(source, &o).unwrap_or_else(|e| panic!("{name}: build failed: {e}"));
    let out = run(&built.output);
    assert!(out.status.success(), "{name}: the native program failed: {}", out.status);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Compile a C file to an object with the same compiler the driver uses.
fn c_object(scratch: &Scratch, name: &str, code: &str) -> PathBuf {
    let cc = driver::find_compiler(None).expect("a compiler");
    let c = scratch.path(&format!("{name}.c"));
    let o = scratch.path(&format!("{name}.o"));
    fs::write(&c, code).unwrap();
    let status = Command::new(&cc.path).arg("-c").arg(&c).arg("-o").arg(&o).status().expect("run the C compiler");
    assert!(status.success(), "the C helper must compile");
    o
}

#[test]
fn libc_and_libm_functions_build_and_run() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("libc");
    let src = program(
        "extern fn llabs(x: i64) i64\nextern fn toupper(c: i32) i32\nextern fn fabs(x: double) double\nsafe extern fn sqrtf(x: float) float\n\
         extern fn hypot(x: f64, y: f64) f64",
        "    let a = unsafe { llabs(-3) }\n    let b = unsafe { toupper(97) }\n    let c = unsafe { fabs(-2.5) }\n    let d = sqrtf(16.0 as float)\n    let e = unsafe { hypot(3.0 as f64, 4.0 as f64) }\n    println(a, b, c, d, e)",
    );
    // (cbrt(27.0) is not used: glibc returns 3.0000000000000004 for it, so it would test the C library. `llabs`, not
    // `labs`: `labs` takes a C `long`, which is 32 bits on a 32-bit host, so an `i64` declaration would be wrong there.)
    assert_eq!(build_and_run(&scratch, "libc", &src, &[]), "3 65 2.5 4 5\n");
}

const SCALARS_C: &str = "
signed char c_neg8(signed char x) { return (signed char)(-x); }
unsigned char c_add_u8(unsigned char a, unsigned char b) { return (unsigned char)(a + b); }
short c_dbl16(short x) { return (short)(x * 2); }
unsigned short c_inc_u16(unsigned short x) { return (unsigned short)(x + 1); }
_Bool c_not(_Bool b) { return !b; }
int c_sum3(int a, int b, int c) { return a + b + c; }
unsigned int c_umax(void) { return 4294967295u; }
long long c_mul64(long long a, long long b) { return a * b; }
float c_halve(float x) { return x / 2.0f; }
double c_mix(double a, float b) { return a + (double)b; }
static int counter;
void c_bump(int by) { counter += by; }
int c_counter(void) { return counter; }
";

#[test]
fn every_scalar_type_crosses_the_c_boundary_correctly() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("scalars");
    let obj = c_object(&scratch, "scalars", SCALARS_C);
    let externs = "extern fn c_neg8(x: i8) i8\nextern fn c_add_u8(a: u8, b: u8) u8\nextern fn c_dbl16(x: i16) i16\n\
                   extern fn c_inc_u16(x: u16) u16\nextern fn c_not(b: bool) bool\nextern fn c_sum3(a: i32, b: i32, c: i32) i32\n\
                   extern fn c_umax() u32\nextern fn c_mul64(a: i64, b: i64) i64\nextern fn c_halve(x: float) float\n\
                   extern fn c_mix(a: double, b: float) double\nextern fn c_bump(by: i32) void\nextern fn c_counter() i32";
    let body = "    unsafe {\n        println(c_neg8(-128))\n        println(c_neg8(100))\n        println(c_add_u8(200, 100))\n\
                \x20       println(c_dbl16(-300))\n        println(c_dbl16(20000))\n        println(c_inc_u16(65535))\n\
                \x20       println(c_not(true))\n        println(c_sum3(1, 2, 3))\n        println(c_umax())\n\
                \x20       println(c_mul64(3000000000, 4))\n        println(c_halve(5.0 as float))\n        println(c_mix(1.5, 2.25 as float))\n\
                \x20       c_bump(5)\n        c_bump(2)\n        println(c_counter())\n    }";
    let want = "-128\n-100\n44\n-600\n-25536\n0\nfalse\n6\n4294967295\n12000000000\n2.5\n3.75\n7\n";
    assert_eq!(build_and_run(&scratch, "scalars", &program(externs, body), &[obj]), want);
}

#[test]
fn link_name_reaches_the_c_function_it_names() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("linkname");
    let obj = c_object(&scratch, "scalars", SCALARS_C);
    let src = program(
        "@link_name(\"c_sum3\")\nextern fn add_three(a: i32, b: i32, c: i32) i32",
        "    let r = unsafe { add_three(10, 20, 30) }\n    println(r)",
    );
    assert_eq!(build_and_run(&scratch, "linkname", &src, &[obj]), "60\n");
}

#[test]
fn an_unsafe_expression_scopes_its_bindings_and_matches_the_interpreter() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("scope");
    let src = "fn main() void {\n    let t = 1\n    let a = unsafe {\n        let t = 10\n        t + 1\n    }\n    println(t, a)\n}\n";
    let want = ubel_llvm::interpret(src);
    assert!(want.error.is_none(), "{:?}", want.error);
    assert_eq!(want.output, "1 11\n");
    assert_eq!(build_and_run(&scratch, "scope", src, &[]), want.output);
}
