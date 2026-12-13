//! `c"text"` in the native backend (docs/FFI_DESIGN.md, slice 2b-1, decision D30; provisional): a static, NUL-terminated
//! `Ptr<u8>`. The emitter makes one private constant per literal that holds the bytes of the text and one NUL, and the
//! value is the address of that constant as an integer as wide as a pointer, like every pointer (slice 2a-2). Nothing is
//! allocated, so a literal is as good in a LOW function as anywhere. The IR tests need no C compiler; the build-and-run
//! test needs one (skipped without, like build.rs; `UBEL_REQUIRE_CC=1` makes that a failure).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ubel_llvm::driver::{self, BuildOptions, OptLevel};
use ubel_llvm::target::Target;

const T32: Target = Target { ptr_bits: 32, long_bits: 32 };
const T64: Target = Target { ptr_bits: 64, long_bits: 64 };

const EXTERNS: &str = r#"extern fn c_len(s: Ptr<u8>) usize
extern fn c_equal(a: Ptr<u8>, b: Ptr<u8>) i32"#;

fn program(body: &str) -> String {
    format!("{EXTERNS}\n\n@tier(low)\nfn main() void {{\n{body}\n}}\n")
}

fn ir_for(source: &str, target: &Target) -> String {
    ubel_llvm::compile_for(source, target).unwrap_or_else(|e| panic!("this program should compile: {e}"))
}

fn refusal(source: &str) -> String {
    match ubel_llvm::compile(source) {
        Ok(_) => panic!("this program should be refused"),
        Err(e) => e.to_string(),
    }
}

fn not_supported(source: &str, words: &str) {
    let msg = refusal(source);
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains(words), "expected `{words}` in: {msg}");
}

/// The text of function `name` in the IR, from its `define` line to the closing brace.
fn function_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let start = ir.find(&format!("@{name}(")).unwrap_or_else(|| panic!("no function {name} in {ir}"));
    let from = ir[..start].rfind("define").expect("a define line");
    let end = ir[start..].find("\n}\n").expect("the end of the function") + start;
    &ir[from..end]
}

// -- The constant ------------------------------------------------------------------------------------------------------

#[test]
fn a_c_string_is_a_constant_of_its_text_and_a_nul() {
    let src = program("    let n = unsafe { c_len(c\"hello\") }\n    println(n)");
    let ir = ir_for(&src, &T64);
    assert!(ir.contains("= private unnamed_addr constant [6 x i8] c\"hello\\00\""), "5 bytes and the NUL: {ir}");
}

#[test]
fn an_empty_literal_is_one_nul() {
    let src = program("    let n = unsafe { c_len(c\"\") }\n    println(n)");
    let ir = ir_for(&src, &T64);
    assert!(ir.contains("constant [1 x i8] c\"\\00\""), "{ir}");
}

#[test]
fn escapes_and_utf8_become_the_bytes_a_c_function_reads() {
    let src = program(
        "    let a = unsafe { c_len(c\"tab\\there\\n\") }\n    let b = unsafe { c_len(c\"say \\\"hi\\\" \\\\ back\") }\n    let c = unsafe { c_len(c\"h\u{e9}llo\") }\n    println(a, b, c)",
    );
    let ir = ir_for(&src, &T64);
    assert!(ir.contains("[10 x i8] c\"tab\\09here\\0A\\00\""), "a tab and a newline: {ir}");
    assert!(ir.contains("c\"say \\22hi\\22 \\5C back\\00\""), "a quote and a backslash: {ir}");
    assert!(ir.contains("[7 x i8] c\"h\\C3\\A9llo\\00\""), "e with an acute accent is two UTF-8 bytes: {ir}");
}

#[test]
fn every_literal_is_its_own_constant() {
    let src = program("    let same = unsafe { c_equal(c\"a\", c\"a\") }\n    println(same)");
    let ir = ir_for(&src, &T64);
    assert_eq!(ir.matches("@.cstr.").count(), 4, "two definitions and two uses: {ir}");
    let mut names: Vec<&str> = ir.lines().filter(|l| l.starts_with("@.cstr.")).filter_map(|l| l.split_whitespace().next()).collect();
    assert_eq!(names.len(), 2, "{ir}");
    names.dedup();
    assert_eq!(names.len(), 2, "two constants with one name would be one definition twice: {ir}");
    assert_eq!(ir.matches("= private unnamed_addr constant [2 x i8] c\"a\\00\"").count(), 2, "{ir}");
}

// -- The value ---------------------------------------------------------------------------------------------------------

#[test]
fn the_address_is_an_integer_as_wide_as_a_pointer() {
    let src = program("    let n = unsafe { c_len(c\"hello\") }\n    println(n)");
    let wide = ir_for(&src, &T64);
    assert!(wide.contains("call i64 @c_len(i64 ptrtoint (ptr @.cstr.") && wide.contains(" to i64))"), "{wide}");
    let narrow = ir_for(&src, &T32);
    // A `usize` result is a pointer-wide integer too: `i32` here.
    assert!(narrow.contains("call i32 @c_len(i32 ptrtoint (ptr @.cstr.") && narrow.contains(" to i32))"), "{narrow}");
    assert!(narrow.contains("declare i32 @c_len(i32)"), "{narrow}");
}

#[test]
fn a_c_string_is_a_pointer_that_is_never_null_and_never_trapped() {
    let src = program("    let p = c\"x\"\n    println(p.is_null())");
    for target in [&T64, &T32] {
        let ir = ir_for(&src, target);
        assert!(ir.lines().any(|l| l.contains("icmp eq i") && l.ends_with(", 0")), "{ir}");
        assert_eq!(ir.matches("call void @ubel_panic(").count(), 0, "{ir}");
    }
}

// -- Tiers: a constant is not allocated --------------------------------------------------------------------------------

#[test]
fn a_c_string_needs_no_allocation_so_a_low_function_may_use_one() {
    let src = format!(
        "{EXTERNS}\n\n@tier(low)\nfn name_len() usize {{\n    return unsafe {{ c_len(c\"abc\") }}\n}}\n\nfn main() void {{\n    println(name_len())\n}}\n"
    );
    let ir = ir_for(&src, &T64);
    let body = function_body(&ir, "ubel_name_len");
    assert!(body.contains("@c_len(i64 ptrtoint (ptr @.cstr."), "{body}");
    for alloc in ["@ubel_gc_alloc(", "@ubel_arena_bump("] {
        assert!(!body.contains(alloc), "the LOW function allocates ({alloc}): {body}");
    }
}

#[test]
fn a_c_string_in_a_low_function_works_from_every_tier() {
    // A c string and the call that reads it are LOW-only (docs/FFI_DESIGN.md, D31): the other tiers call the LOW
    // function and see only the integer it returns, so the constant exists in one function.
    let src = format!(
        "{EXTERNS}\n\n@tier(low)\nfn from_low() usize {{\n    return unsafe {{ c_len(c\"low\") }}\n}}\n\n@tier(mid)\nfn from_mid() usize {{\n    return from_low()\n}}\n\nfn main() void {{\n    println(from_low(), from_mid())\n}}\n"
    );
    let ir = ir_for(&src, &T64);
    assert!(function_body(&ir, "ubel_from_low").contains("ptrtoint (ptr @.cstr."), "the LOW function holds the constant");
    for name in ["ubel_from_mid", "ubel_main"] {
        let body = function_body(&ir, name);
        assert!(!body.contains(".cstr."), "{name} calls the LOW function and holds no constant: {body}");
    }
}

// -- What stays refused ------------------------------------------------------------------------------------------------

#[test]
fn printing_a_c_string_is_refused_like_printing_any_pointer() {
    not_supported(&program("    println(c\"x\")"), "printing a pointer");
}

#[test]
fn a_cast_between_a_c_string_and_bool_or_a_float_is_refused() {
    not_supported(&program("    let b = c\"x\" as bool\n    println(b)"), "a cast between a pointer and `bool` or a float");
    not_supported(&program("    let f = c\"x\" as f64\n    println(f)"), "a cast between a pointer and `bool` or a float");
}

#[test]
fn a_c_string_cannot_be_written_to_a_pointer_of_the_wrong_type_even_here() {
    // Sema says it before the emitter does: a `Ptr<u8>` is not a `Ptr<u32>` and not a `string`.
    for decl in ["let p: Ptr<u32> = c\"x\"", "let s: string = c\"x\""] {
        let msg = refusal(&program(&format!("    {decl}\n    println(1)")));
        assert!(msg.contains("type mismatch"), "{decl}: {msg}");
    }
}

// -- Build and run -----------------------------------------------------------------------------------------------------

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
        let p = std::env::temp_dir().join(format!("ubel-cstr-{}-{tag}", std::process::id()));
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

fn c_object(scratch: &Scratch, flags: &[&str], code: &str) -> PathBuf {
    let cc = driver::find_compiler(None).expect("a compiler");
    let c = scratch.path("helper.c");
    let o = scratch.path(if flags.is_empty() { "helper.o" } else { "helper32.o" });
    fs::write(&c, code).unwrap();
    let st = Command::new(&cc.path).args(flags).arg("-c").arg(&c).arg("-o").arg(&o).status().expect("run the C compiler");
    assert!(st.success(), "the C helper must compile");
    o
}

fn build_and_run(scratch: &Scratch, name: &str, source: &str, flags: &[&str], object: &Path) -> Output {
    let mut o = BuildOptions::new(scratch.path(name));
    o.tmp_base = Some(scratch.path("tmp"));
    o.opt = OptLevel::O0;
    o.extra_flags = flags.iter().map(|s| s.to_string()).chain(std::iter::once(object.display().to_string())).collect();
    let built = driver::build(source, &o).unwrap_or_else(|e| panic!("{name}: build failed: {e}"));
    Command::new(&built.output).output().unwrap_or_else(|e| panic!("cannot run {}: {e}", built.output.display()))
}

const LEN_C: &str = r#"#include <stddef.h>
#include <string.h>
size_t c_len(const char *s) { return strlen(s); }
int c_equal(const char *a, const char *b) { return strcmp(a, b) == 0; }
"#;

const LEN_UBL: &str = r#"extern fn c_len(s: Ptr<u8>) usize
extern fn c_equal(a: Ptr<u8>, b: Ptr<u8>) i32

@tier(low)
fn low_len() usize {
    return unsafe { c_len(c"from low") }
}

@tier(low)
fn main() void {
    unsafe {
        println(c_len(c"hello"), c_len(c""), c_len(c"tab\there\n"), c_len(c"say \"hi\" \\ back"), c_len(c"h\u00e9llo"))
        println(c_equal(c"abc", c"abc"), c_equal(c"abc", c"abd"), c_equal(c"", c""))
    }
    println(low_len())
}
"#;

const LEN_OUT: &str = "5 0 9 15 6\n1 0 1\n8\n";

#[test]
fn c_reads_the_literals_it_is_given() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("run");
    let src = LEN_UBL.replace("\\u00e9", "\u{e9}");
    let obj = c_object(&scratch, &[], LEN_C);
    let out = build_and_run(&scratch, "run", &src, &[], &obj);
    assert!(out.status.success(), "{:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), LEN_OUT);
}

#[test]
fn c_reads_the_literals_at_32_bits_too() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("run32");
    if !can_run_32_bit(&scratch) {
        eprintln!("skipped: this machine cannot build and run a 32-bit program");
        return;
    }
    let src = LEN_UBL.replace("\\u00e9", "\u{e9}");
    let obj = c_object(&scratch, &["-m32"], LEN_C);
    let out = build_and_run(&scratch, "run32", &src, &["-m32"], &obj);
    assert!(out.status.success(), "{:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), LEN_OUT);
}
