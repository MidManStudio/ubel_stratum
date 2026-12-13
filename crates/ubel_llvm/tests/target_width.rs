//! The target widths (docs/FFI_DESIGN.md, decisions D16 and D17, step 4a): `usize` and `isize` follow the pointer
//! width, the driver asks clang what that is, and `ubel-llvm emit` takes the widths on its command line. Sema and the
//! interpreter keep modelling 64 bits; only a 32-bit native build narrows, so a literal that does not fit is refused
//! there. The IR tests need no C compiler. The build tests need clang; the `-m32` ones also need a 32-bit C library
//! and are skipped without (`UBEL_REQUIRE_CC=1` makes a missing clang a failure).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ubel_llvm::driver::{self, BuildOptions, OptLevel};
use ubel_llvm::target::{query, target_flags};
use ubel_llvm::{compile_for, Target};

const T32: Target = Target { ptr_bits: 32, long_bits: 32 };
const T64: Target = Target { ptr_bits: 64, long_bits: 64 };

fn ir_for(src: &str, t: &Target) -> String {
    compile_for(src, t).unwrap_or_else(|e| panic!("this program should compile: {e}"))
}

fn refusal_for(src: &str, t: &Target) -> String {
    match compile_for(src, t) {
        Ok(_) => panic!("this program should be refused"),
        Err(e) => e.to_string(),
    }
}

const SIZES: &str = "fn grow(a: usize) usize {\n    return a + 1\n}\n\nfn widen(a: usize, b: isize) isize {\n    return b + 1\n}\n\n\
                     fn main() void {\n    println(grow(1), widen(2, 3))\n}\n";

// -- The target and how clang is asked for it -------------------------------------------------------------------

#[test]
fn the_default_target_is_64_bit() {
    assert_eq!(Target::default(), T64);
}

#[test]
fn the_widths_are_read_from_clangs_predefined_macros() {
    let lp64 = "#define __SIZEOF_INT__ 4\n#define __SIZEOF_LONG__ 8\n#define __SIZEOF_POINTER__ 8\n";
    let ilp32 = "#define __SIZEOF_LONG__ 4\n#define __SIZEOF_POINTER__ 4\n";
    let llp64 = "#define __SIZEOF_POINTER__ 8\n#define __SIZEOF_LONG__ 4\n";
    assert_eq!(Target::from_predefined_macros(lp64), Some(T64));
    assert_eq!(Target::from_predefined_macros(ilp32), Some(T32));
    assert_eq!(Target::from_predefined_macros(llp64), Some(Target { ptr_bits: 64, long_bits: 32 }));
}

#[test]
fn an_unreadable_or_unsupported_target_is_none() {
    assert_eq!(Target::from_predefined_macros(""), None);
    assert_eq!(Target::from_predefined_macros("#define __SIZEOF_POINTER__ 8\n"), None, "no long");
    assert_eq!(Target::from_predefined_macros("#define __SIZEOF_LONG__ 8\n"), None, "no pointer");
    // A 16-bit pointer must not be taken for a 32-bit one.
    assert_eq!(Target::from_predefined_macros("#define __SIZEOF_POINTER__ 2\n#define __SIZEOF_LONG__ 4\n"), None);
    assert_eq!(Target::from_predefined_macros("#define __SIZEOF_POINTER__ x\n#define __SIZEOF_LONG__ 8\n"), None);
    assert_eq!(Target::from_predefined_macros("// #define __SIZEOF_POINTER__ 8\n#define __SIZEOF_LONG__ 8\n"), None);
}

#[test]
fn only_the_flags_that_can_change_the_target_are_asked_with() {
    let args: Vec<String> = [
        "helpers.c", "-m32", "-O3", "libfoo.a", "-lfoo", "-L/x", "--target=armv7a-linux-androideabi21", "-target", "i686-linux-gnu",
        "-fsanitize=address", "-mllvm", "-debug", "-arch", "arm64", "-march=armv8-a", "-DNAME=1", "-I/inc", "foo.o",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(
        target_flags(&args),
        vec!["-m32", "--target=armv7a-linux-androideabi21", "-target", "i686-linux-gnu", "-arch", "arm64", "-march=armv8-a"]
    );
    assert!(target_flags(&[]).is_empty());
}

#[test]
fn clang_reports_the_widths_it_will_link_for() {
    let Ok(cc) = driver::find_compiler(None) else {
        eprintln!("skipped: no usable clang");
        return;
    };
    let host = query(&cc.path, &[]).expect("the compiler answers for its own target");
    assert_eq!(host.ptr_bits as usize, usize::BITS as usize, "the default target is the host's");
    // The preprocessor needs no headers, so these answer without a 32-bit libc. They are skipped, not failed, where
    // this clang does not know the target at all (an ARM-only build, say).
    if let Some(t) = query(&cc.path, &["-m32".to_string()]) {
        assert_eq!(t, T32);
    }
    if let Some(t) = query(&cc.path, &["--target=x86_64-pc-windows-gnu".to_string()]) {
        assert_eq!(t, Target { ptr_bits: 64, long_bits: 32 }, "64-bit Windows has a 32-bit long");
    }
    if let Some(t) = query(&cc.path, &["--target=armv7a-linux-androideabi21".to_string()]) {
        assert_eq!(t, T32);
    }
}

// -- What the emitter does with the width ---------------------------------------------------------------------------

#[test]
fn usize_and_isize_follow_the_pointer_width_in_the_ir() {
    let at64 = ir_for(SIZES, &T64);
    assert!(at64.contains("define i64 @ubel_grow(i64 "), "{at64}");
    assert!(at64.contains("define i64 @ubel_widen(i64 %.arg0, i64 %.arg1)"), "{at64}");
    let at32 = ir_for(SIZES, &T32);
    assert!(at32.contains("define i32 @ubel_grow(i32 "), "{at32}");
    assert!(at32.contains("define i32 @ubel_widen(i32 %.arg0, i32 %.arg1)"), "{at32}");
}

#[test]
fn compile_without_a_target_is_the_64_bit_one() {
    // `compile` is what every caller that has no target in hand uses (the wasm demo, the interpreter comparison).
    let out = ubel_llvm::compile(SIZES).unwrap_or_else(|e| panic!("{e}"));
    assert!(out.contains("define i64 @ubel_grow(i64 "), "{out}");
}

#[test]
fn a_closure_that_gives_a_usize_follows_the_width_too() {
    // Sema types a closure's result and the emitter must agree with it, through `ty_of_sema` as well as `ty_of_type`
    // (found by example 35 at -m32: a `fn(u8) usize` returned from a function).
    let src = "fn make_widener(k: usize) fn(u8) usize {\n    return fn(x: u8) (x as usize) * k\n}\n\nfn make_isize(k: isize) fn(i8) isize {\n    return fn(x: i8) (x as isize) * k\n}\n\n\
               fn main() void {\n    let w = make_widener(3)\n    let n = make_isize(-2)\n    println(w(200), n(-5))\n}\n";
    assert!(compile_for(src, &T64).is_ok());
    let out = ir_for(src, &T32);
    for lambda in ["@ubel_lambda.0(ptr %.clo, i8 %.arg0)", "@ubel_lambda.1(ptr %.clo, i8 %.arg0)"] {
        assert!(out.contains(&format!("define internal i32 {lambda}")), "{lambda}: {out}");
    }
    let at64 = ir_for(src, &T64);
    assert!(at64.contains("define internal i64 @ubel_lambda.0(ptr %.clo, i8 %.arg0)"), "{at64}");
}

#[test]
fn the_long_width_does_not_change_usize() {
    let t = Target { ptr_bits: 64, long_bits: 32 };
    assert!(ir_for(SIZES, &t).contains("define i64 @ubel_grow(i64 "));
}

#[test]
fn int_long_and_i64_stay_64_bit_on_a_32_bit_target() {
    // Three functions: sema keeps these three types apart, so they cannot meet in one expression.
    let src = "fn f(a: int) int {\n    return a + 1\n}\n\nfn g(b: long) long {\n    return b + 1\n}\n\nfn h(c: i64) i64 {\n    return c + 1\n}\n\n\
               fn main() void {\n    println(f(1), g(2), h(3))\n}\n";
    let at32 = ir_for(src, &T32);
    for name in ["f", "g", "h"] {
        assert!(at32.contains(&format!("define i64 @ubel_{name}(i64 %.arg0)")), "{name}: {at32}");
    }
}

#[test]
fn a_usize_literal_that_does_not_fit_is_refused_on_a_32_bit_target() {
    let fits = "fn main() void {\n    let x: usize = 4294967295\n    println(x)\n}\n";
    let big = "fn main() void {\n    let x: usize = 4294967296\n    println(x)\n}\n";
    assert!(compile_for(fits, &T32).is_ok());
    assert!(compile_for(big, &T64).is_ok(), "64-bit pointers hold it");
    let msg = refusal_for(big, &T32);
    assert!(msg.contains("32-bit target"), "{msg}");
    assert!(msg.contains("`usize`"), "{msg}");
}

#[test]
fn a_suffixed_usize_literal_is_checked_too() {
    let src = "fn main() void {\n    let x = 5000000000usize\n    println(x)\n}\n";
    assert!(compile_for(src, &T64).is_ok());
    assert!(refusal_for(src, &T32).contains("32-bit target"));
}

#[test]
fn an_isize_literal_that_does_not_fit_is_refused_on_a_32_bit_target() {
    let fits = "fn main() void {\n    let x: isize = -2147483648\n    println(x)\n}\n";
    let big = "fn main() void {\n    let x: isize = 2147483649\n    println(x)\n}\n";
    assert!(compile_for(fits, &T32).is_ok());
    assert!(compile_for(big, &T64).is_ok());
    assert!(refusal_for(big, &T32).contains("`isize`"));
}

#[test]
fn usize_and_isize_are_accepted_in_an_extern_signature() {
    let src = "extern fn c_size(n: usize, m: isize) usize\n\n@tier(low)\nfn main() void {\n    let r = unsafe { c_size(1, 2) }\n    println(r)\n}\n";
    assert!(ir_for(src, &T64).contains("declare i64 @c_size(i64, i64)"));
    assert!(ir_for(src, &T32).contains("declare i32 @c_size(i32, i32)"));
}

// -- The command line --------------------------------------------------------------------------------------------------

fn emit_cli(args: &[&str], tag: &str) -> (bool, String) {
    let dir = std::env::temp_dir().join(format!("ubel-target-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("sizes.ubl");
    fs::write(&src, SIZES).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ubel-llvm")).arg("emit").arg(&src).args(args).output().expect("run ubel-llvm");
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let _ = fs::remove_dir_all(&dir);
    (out.status.success(), text)
}

#[test]
fn the_command_line_takes_the_widths() {
    let (ok, text) = emit_cli(&[], "default");
    assert!(ok && text.contains("define i64 @ubel_grow(i64 "), "{text}");
    let (ok, text) = emit_cli(&["--ptr-bits", "32"], "p32");
    assert!(ok && text.contains("define i32 @ubel_grow(i32 "), "{text}");
    let (ok, text) = emit_cli(&["--ptr-bits", "64", "--long-bits", "32"], "p64l32");
    assert!(ok && text.contains("define i64 @ubel_grow(i64 "), "{text}");
}

#[test]
fn an_unsupported_width_is_a_usage_error() {
    for bad in [["--ptr-bits", "16"], ["--ptr-bits", "x"], ["--long-bits", "48"]] {
        let (ok, text) = emit_cli(&bad, "bad");
        assert!(!ok, "{bad:?} must not succeed: {text}");
        assert!(text.contains("usage"), "{text}");
    }
    let (ok, _) = emit_cli(&["--ptr-bits"], "missing");
    assert!(!ok, "a flag with no value is a usage error");
}

// -- Build and run -----------------------------------------------------------------------------------------------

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
        let p = std::env::temp_dir().join(format!("ubel-width-{}-{tag}", std::process::id()));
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

fn run(exe: &Path) -> String {
    let out = Command::new(exe).output().unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()));
    assert!(out.status.success(), "the native program failed: {}", out.status);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Can this machine build and run a 32-bit program? Not every one can (no 32-bit C library, or no 32-bit execution).
fn can_run_32_bit(scratch: &Scratch) -> bool {
    let Ok(cc) = driver::find_compiler(None) else { return false };
    let c = scratch.path("probe.c");
    let exe = scratch.path("probe32");
    fs::write(&c, "#include <stdio.h>\nint main(void) { printf(\"ok\"); return 0; }\n").unwrap();
    let built = Command::new(&cc.path).arg("-m32").arg(&c).arg("-o").arg(&exe).output().map(|o| o.status.success()).unwrap_or(false);
    built && Command::new(&exe).output().map(|o| o.status.success() && o.stdout == b"ok").unwrap_or(false)
}

fn build_and_run(scratch: &Scratch, name: &str, source: &str, extra: &[&str], objects: &[PathBuf]) -> String {
    let mut o = BuildOptions::new(scratch.path(name));
    o.tmp_base = Some(scratch.path("tmp"));
    o.opt = OptLevel::O0;
    o.extra_flags = extra.iter().map(|s| s.to_string()).chain(objects.iter().map(|p| p.display().to_string())).collect();
    let built = driver::build(source, &o).unwrap_or_else(|e| panic!("{name}: build failed: {e}"));
    run(&built.output)
}

const PROGRAM: &str = "struct Cell {\n    tag: u8\n    n:   usize\n    d:   isize\n}\n\nfn bump(c: Cell) usize {\n    return c.n + 1\n}\n\n\
                       fn main() void {\n    let c = Cell { tag = 7, n = 41, d = -5 }\n    let total: usize = bump(c) + 100\n\
                       \x20   let back: isize = c.d * 2\n    let wide = total as i64\n    println(c.tag, c.n, c.d)\n\
                       \x20   println(total, back, wide)\n    println(total as u8, back as i32)\n}\n";

#[test]
fn usize_and_isize_arithmetic_and_layout_match_the_interpreter_at_the_host_width() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("host");
    let want = ubel_llvm::interpret(PROGRAM);
    assert!(want.error.is_none(), "{:?}", want.error);
    assert_eq!(build_and_run(&scratch, "host", PROGRAM, &[], &[]), want.output);
}

#[test]
fn the_same_program_matches_the_interpreter_at_32_bits() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("m32");
    if !can_run_32_bit(&scratch) {
        eprintln!("skipped: this machine cannot build and run a 32-bit program");
        return;
    }
    let want = ubel_llvm::interpret(PROGRAM);
    assert!(want.error.is_none(), "{:?}", want.error);
    // The driver asks clang with -m32 and emits `usize` as 32 bits, so the struct is laid out for a 32-bit pointer.
    assert_eq!(build_and_run(&scratch, "m32", PROGRAM, &["-m32"], &[]), want.output);
}

const SIZE_C: &str = "#include <stddef.h>\n#include <stdint.h>\nsize_t c_size_echo(size_t x) { return x + 1; }\n\
                      ptrdiff_t c_ssize_neg(ptrdiff_t x) { return -x; }\n";

const SIZE_UBL: &str = "extern fn c_size_echo(x: usize) usize\nextern fn c_ssize_neg(x: isize) isize\n\n@tier(low)\nfn main() void {\n    unsafe {\n\
                        \x20       println(c_size_echo(41))\n        println(c_ssize_neg(5))\n        println(c_ssize_neg(-9))\n    }\n}\n";

fn c_object(scratch: &Scratch, flags: &[&str]) -> PathBuf {
    let cc = driver::find_compiler(None).expect("a compiler");
    let c = scratch.path("size.c");
    let o = scratch.path("size.o");
    fs::write(&c, SIZE_C).unwrap();
    let st = Command::new(&cc.path).args(flags).arg("-c").arg(&c).arg("-o").arg(&o).status().expect("run the C compiler");
    assert!(st.success(), "the C helper must compile");
    o
}

#[test]
fn size_t_and_ptrdiff_t_cross_the_boundary_at_the_host_width() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("sizeh");
    let obj = c_object(&scratch, &[]);
    assert_eq!(build_and_run(&scratch, "sizeh", SIZE_UBL, &[], &[obj]), "42\n-5\n9\n");
}

#[test]
fn size_t_and_ptrdiff_t_cross_the_boundary_at_32_bits() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("size32");
    if !can_run_32_bit(&scratch) {
        eprintln!("skipped: this machine cannot build and run a 32-bit program");
        return;
    }
    let obj = c_object(&scratch, &["-m32"]);
    assert_eq!(build_and_run(&scratch, "size32", SIZE_UBL, &["-m32"], &[obj]), "42\n-5\n9\n");
}
