//! `Ptr<T>` in the native backend (docs/FFI_DESIGN.md, decisions D28 and D29, slice 2a-2). A pointer is an unsigned
//! integer as wide as a pointer, like a handle, but it may be NULL: `p.is_null()` is a comparison with zero, a cast to a
//! pointer and an extern result that is a pointer are never trapped. `xs.as_ptr()` is the address of a list's array
//! (NULL while the list never held an element). A pointer may point to a number, a `bool`, another pointer or a handle,
//! and a cast turns any pointer into any other (C style); what stays refused is pinned here too (a pointer to a string,
//! a struct or a list, printing, an optional, a cast to or from `bool` or a float), each by the words that tell it apart.
//! The IR tests need no C compiler; the build-and-run tests need one (skipped without, like build.rs;
//! `UBEL_REQUIRE_CC=1` makes that a failure).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ubel_llvm::driver::{self, BuildOptions, OptLevel};
use ubel_llvm::target::Target;

const T32: Target = Target { ptr_bits: 32, long_bits: 32 };
const T64: Target = Target { ptr_bits: 64, long_bits: 64 };

const EXTERNS: &str = r#"extern type Counter
extern fn sum_bytes(bytes: Ptr<u8>, len: usize) u64
extern fn fill_ptrs(out: Ptr<Ptr<u8>>, n: usize)
extern fn c_new(start: i64) Counter
extern fn c_sum(cs: Ptr<Counter>, n: usize) i64
extern fn get_buf() Ptr<u8>"#;

fn program(externs: &str, body: &str) -> String {
    format!("{externs}\n\nfn main() void {{\n{body}\n}}\n")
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

/// The lines of the IR that mention `needle`, for a failure message that shows the part that matters.
fn lines_with<'a>(text: &'a str, needle: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.contains(needle)).collect()
}

// -- The lowering ------------------------------------------------------------------------------------------------

#[test]
fn a_pointer_is_an_integer_as_wide_as_a_pointer() {
    let src = program(
        EXTERNS,
        r#"    let xs: List<u8> = List.new()
    let n = unsafe { sum_bytes(xs.as_ptr(), 0) }
    let slots: List<Ptr<u8>> = List.new()
    unsafe { fill_ptrs(slots.as_ptr(), 0) }
    let cs: List<Counter> = List.new()
    let total = unsafe { c_sum(cs.as_ptr(), 0) }
    println(n, total)"#,
    );
    let wide = ir_for(&src, &T64);
    assert!(wide.contains("declare i64 @sum_bytes(i64, i64)"), "{wide}");
    assert!(wide.contains("declare void @fill_ptrs(i64, i64)"), "a pointer to a pointer is one integer too: {wide}");
    assert!(wide.contains("declare i64 @c_sum(i64, i64)"), "a pointer to a handle is one integer too: {wide}");
    let narrow = ir_for(&src, &T32);
    assert!(narrow.contains("declare i64 @sum_bytes(i32, i32)"), "{narrow}");
    assert!(narrow.contains("declare void @fill_ptrs(i32, i32)"), "{narrow}");
    assert!(narrow.contains("declare i64 @c_sum(i32, i32)"), "{narrow}");
}

#[test]
fn as_ptr_loads_the_array_address_of_the_list_and_converts_it_to_an_integer() {
    let src = program(EXTERNS, "    let xs: List<u8> = List.new()\n    let p = xs.as_ptr()\n    let n = unsafe { sum_bytes(p, 0) }\n    println(n)");
    for (target, int) in [(&T64, "i64"), (&T32, "i32")] {
        let out = ir_for(&src, target);
        assert_eq!(out.matches("= ptrtoint ptr %").count(), 1, "one conversion, in as_ptr: {out}");
        assert!(out.contains(&format!(" to {int}\n")), "the integer is as wide as a pointer: {out}");
        // The array pointer is field 2 of the list header { len, cap, data }.
        assert!(out.contains("getelementptr inbounds %ubel.list, ptr %t") && out.contains("i32 0, i32 2"), "{out}");
    }
}

#[test]
fn a_null_test_is_a_comparison_with_zero_and_nothing_stops_the_program() {
    let src = program(EXTERNS, "    let p = unsafe { get_buf() }\n    println(p.is_null())");
    let wide = ir_for(&src, &T64);
    assert!(lines_with(&wide, "icmp eq i64 %t").iter().any(|l| l.ends_with(", 0")), "{wide}");
    assert_eq!(wide.matches("call void @ubel_panic(").count(), 0, "a pointer result is never trapped: {wide}");
    assert!(!wide.contains("returned NULL"), "{wide}");
    let narrow = ir_for(&src, &T32);
    assert!(lines_with(&narrow, "icmp eq i32 %t").iter().any(|l| l.ends_with(", 0")), "{narrow}");
    assert_eq!(narrow.matches("call void @ubel_panic(").count(), 0, "{narrow}");
}

#[test]
fn a_cast_to_a_pointer_is_not_trapped_where_a_cast_to_a_handle_is() {
    let to_ptr = program(EXTERNS, "    let z = 0\n    let p = z as Ptr<u8>\n    println(p.is_null())");
    let out = ir(&to_ptr);
    assert_eq!(out.matches("call void @ubel_panic(").count(), 0, "0 as Ptr<u8> is NULL, not an error: {out}");
    let to_handle = program(EXTERNS, "    let z = 0\n    let h = z as Counter\n    println(1)");
    let out = ir(&to_handle);
    assert_eq!(out.matches("call void @ubel_panic(").count(), 1, "0 as Counter stops the program: {out}");
}

#[test]
fn a_cast_between_pointer_types_costs_nothing() {
    let src = program(
        EXTERNS,
        "    let xs: List<u32> = List.new()\n    let q = xs.as_ptr() as Ptr<u8>\n    let n = unsafe { sum_bytes(q, 4) }\n    println(n)",
    );
    for target in [&T64, &T32] {
        let out = ir_for(&src, target);
        for op in [" trunc ", " zext ", " sext "] {
            assert!(!out.contains(op), "a pointer to another pointer type is the same integer ({op}): {out}");
        }
    }
}

#[test]
fn a_cast_to_an_integer_and_back_follows_the_integer_rules() {
    // A pointer is unsigned and as wide as a pointer: a narrower integer truncates it, a wider one zero-extends it, an
    // integer of its own width changes nothing, and an integer widens by its own signedness on the way in.
    let count = |out: &str, op: &str| out.matches(op).count();
    let narrow_int = program(EXTERNS, "    let p = unsafe { get_buf() }\n    let b = p as i32\n    println(b)");
    assert_eq!(count(&ir_for(&narrow_int, &T64), "trunc i64 %t"), 1, "p as i32 narrows at 64 bits");
    assert_eq!(count(&ir_for(&narrow_int, &T32), "trunc i64 %t"), 0, "p as i32 is the same width at 32 bits");
    let wide_int = program(EXTERNS, "    let p = unsafe { get_buf() }\n    let c = p as i64\n    println(c)");
    assert_eq!(count(&ir_for(&wide_int, &T64), "zext i32 %t"), 0, "p as i64 is the same width at 64 bits");
    assert_eq!(count(&ir_for(&wide_int, &T32), "zext i32 %t"), 1, "a pointer is unsigned: p as i64 zero-extends at 32 bits");
    let from_int = program(EXTERNS, "    let n = 7 as i32\n    let q = n as Ptr<u8>\n    println(q.is_null())");
    assert_eq!(count(&ir_for(&from_int, &T64), "sext i32 %t"), 1, "a signed integer widens by sign into a pointer");
    assert_eq!(count(&ir_for(&from_int, &T32), "sext i32 %t"), 0, "an i32 is the width of a pointer at 32 bits");
    let same = program(EXTERNS, "    let p = unsafe { get_buf() }\n    let a = p as usize\n    println(a)");
    let out = ir_for(&same, &T64);
    for op in [" trunc ", " zext ", " sext "] {
        assert!(!out.contains(op), "p as usize is the identity at 64 bits ({op}): {out}");
    }
}

#[test]
fn pointers_live_in_fields_lists_parameters_results_and_compare_by_address() {
    let src = format!(
        r#"{EXTERNS}

struct Pair {{
    left: Ptr<u8>
    right: Ptr<u8>
    tag: int
}}

fn pick(p: Pair, second: bool) Ptr<u8> {{
    if second {{
        return p.right
    }}
    return p.left
}}

fn main() void {{
    let xs: List<u8> = List.new()
    let first = xs.as_ptr()
    let p = Pair {{ left = first, right = unsafe {{ get_buf() }}, tag = 0 }}
    let ps: List<Ptr<u8>> = List.new()
    ps.push(pick(p, false))
    ps.push(pick(p, true))
    println(ps[0] == first, ps[1] != first, ps[0].is_null())
}}
"#
    );
    for target in [&T64, &T32] {
        let out = ir_for(&src, target);
        assert!(out.contains("icmp eq "), "{out}");
        assert_eq!(out.matches("call void @ubel_panic(").count(), 0, "a list of pointers or a pointer field is never trapped: {out}");
    }
}

#[test]
fn an_element_type_found_later_still_gives_a_pointer() {
    // Sema fixes the element type after the pointer is made: the pointer's own type does not depend on it.
    let src = program(EXTERNS, "    let xs = List.new()\n    let p = xs.as_ptr()\n    xs.push(5 as u8)\n    let n = unsafe { sum_bytes(p, 1) }\n    println(n)");
    let out = ir(&src);
    assert_eq!(out.matches("= ptrtoint ptr %").count(), 1, "{out}");
}

#[test]
fn a_list_of_pointers_takes_its_element_type_from_sema_alone() {
    // No annotation: the list's element type is the pointer sema found from the push, which `ty_of_sema` has to lower.
    let src = program(EXTERNS, "    let xs: List<u8> = List.new()\n    let ps = List.new()\n    ps.push(xs.as_ptr())\n    println(ps[0].is_null())");
    for target in [&T64, &T32] {
        ir_for(&src, target);
    }
}

#[test]
fn every_list_of_numbers_or_bool_has_a_pointer() {
    for elem in ["bool", "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "int", "usize", "f32", "f64"] {
        let src = program("", &format!("    let xs: List<{elem}> = List.new()\n    println(xs.as_ptr().is_null())"));
        let out = ir(&src);
        assert_eq!(out.matches("= ptrtoint ptr %").count(), 1, "{elem}: {out}");
    }
}

#[test]
fn a_pointer_goes_through_a_function_that_is_not_extern() {
    let src = format!(
        "{EXTERNS}\n\n@tier(low)\nfn is_none(p: Ptr<u8>) bool {{\n    return p.is_null()\n}}\n\nfn main() void {{\n    println(is_none(unsafe {{ get_buf() }}))\n}}\n"
    );
    let out = ir(&src);
    assert!(out.contains("define i1 @ubel_is_none(i64 "), "{out}");
}

#[test]
fn a_pointer_to_the_spelled_int_is_fine_outside_an_extern_signature() {
    // `int` is Ubel's 64-bit integer; only an extern signature has to say which C integer it means (D15).
    let src = "fn first(p: Ptr<int>) bool {\n    return p.is_null()\n}\n\nfn main() void {\n    let xs: List<int> = List.new()\n    println(first(xs.as_ptr()))\n}\n";
    ir(src);
}

// -- What stays refused ---------------------------------------------------------------------------------------------

#[test]
fn a_pointer_to_a_string_a_struct_an_enum_or_a_list_is_refused() {
    let ptr_to = |ty: &str| format!("struct S {{\n    a: int\n}}\n\nenum E {{\n    A\n    B\n}}\n\nfn f(p: Ptr<{ty}>) void {{\n    println(1)\n}}\n\nfn main() void {{\n    println(1)\n}}\n");
    for ty in ["string", "S", "E", "List<int>"] {
        not_supported(&ptr_to(ty), "a pointer to this type");
    }
}

#[test]
fn a_pointer_to_void_or_short_is_refused_with_its_own_words() {
    let ptr_to = |ty: &str| format!("fn f(p: Ptr<{ty}>) void {{\n    println(1)\n}}\n\nfn main() void {{\n    println(1)\n}}\n");
    not_supported(&ptr_to("void"), "a pointer to `void`");
    not_supported(&ptr_to("short"), "a pointer to `short` or `ushort`");
    not_supported(&ptr_to("ushort"), "a pointer to `short` or `ushort`");
}

#[test]
fn as_ptr_on_a_list_of_ubel_objects_is_refused() {
    for elem in ["string", "List<int>"] {
        let src = program("", &format!("    let xs: List<{elem}> = List.new()\n    let p = xs.as_ptr()\n    println(1)"));
        not_supported(&src, "`as_ptr` on a list of strings, structs, enums or lists");
    }
    let structs = "struct S {\n    a: int\n}\n\nfn main() void {\n    let xs: List<S> = List.new()\n    let p = xs.as_ptr()\n    println(1)\n}\n";
    not_supported(structs, "`as_ptr` on a list of strings, structs, enums or lists");
}

#[test]
fn printing_a_pointer_is_refused_directly_in_a_string_and_in_a_list() {
    for body in [
        "    let p = unsafe { get_buf() }\n    println(p)",
        "    let p = unsafe { get_buf() }\n    println($\"at {p}\")",
        "    let p = unsafe { get_buf() }\n    let s = $\"at {p}\"\n    println(s)",
        "    let p = unsafe { get_buf() }\n    let ps: List<Ptr<u8>> = List.new()\n    ps.push(p)\n    println(ps)",
    ] {
        not_supported(&program(EXTERNS, body), "printing a pointer");
    }
}

#[test]
fn an_address_and_a_null_test_print_through_a_cast_or_a_method() {
    let out = ir(&program(EXTERNS, "    let p = unsafe { get_buf() }\n    println(p as usize)\n    println(p.is_null())"));
    assert!(out.contains("@ubel_print_u64(") && out.contains("@ubel_print_bool("), "{out}");
}

#[test]
fn an_optional_pointer_is_refused_wherever_it_is_written_or_inferred() {
    let parameter = "fn show(p: Ptr<u8>?) void {\n    println(1)\n}\n\nfn main() void {\n    show(null)\n}\n";
    not_supported(parameter, "an optional pointer");
    let local = program(EXTERNS, "    let p = unsafe { get_buf() }\n    let m: Ptr<u8>? = p\n    println(1)");
    not_supported(&local, "an optional pointer");
    let field = "struct S {\n    p: Ptr<u8>?\n    n: int\n}\n\nfn main() void {\n    println(1)\n}\n";
    not_supported(field, "an optional pointer");
    // `pop` on a list of pointers gives `Ptr<u8>?` without the program writing it.
    let popped = program(EXTERNS, "    let p = unsafe { get_buf() }\n    let ps: List<Ptr<u8>> = List.new()\n    ps.push(p)\n    let x = ps.pop()\n    println(1)");
    not_supported(&popped, "an optional pointer");
}

#[test]
fn a_cast_between_a_pointer_and_bool_or_a_float_is_refused() {
    for body in [
        "    let p = unsafe { get_buf() }\n    let b = p as bool\n    println(b)",
        "    let p = unsafe { get_buf() }\n    let f = p as f64\n    println(f)",
        "    let x = 1.5\n    let p = x as Ptr<u8>\n    println(p.is_null())",
        "    let b = true\n    let p = b as Ptr<u8>\n    println(p.is_null())",
    ] {
        not_supported(&program(EXTERNS, body), "a cast between a pointer and `bool` or a float");
    }
}

#[test]
fn a_c_integer_spelling_inside_a_pointer_in_an_extern_signature_is_refused() {
    // D15 reaches through the pointer: `Ptr<int>` would be a pointer to a 64-bit integer where C's `int *` is 32 bits.
    for decl in [
        "extern fn f(p: Ptr<int>) void",
        "extern fn f(p: Ptr<Ptr<long>>) void",
        "extern fn f() Ptr<uint>",
        "extern fn f(p: Ptr<byte>, n: usize) void",
    ] {
        let msg = refusal(&program(decl, "    println(1)"));
        assert!(msg.contains("in an extern signature"), "{decl}: {msg}");
    }
    // The width-explicit spellings are what a C signature uses, and they pass.
    ir(&program("extern fn f(p: Ptr<i32>, q: Ptr<Ptr<u8>>, r: Ptr<f64>, s: Ptr<bool>) void", "    println(1)"));
}

#[test]
fn a_method_that_is_not_there_on_a_pointer_does_not_compile() {
    // `is_null` is the only method of a pointer; sema says so before the emitter sees it.
    let src = program(EXTERNS, "    let p = unsafe { get_buf() }\n    println(p.len())");
    assert!(ubel_llvm::compile(&src).is_err());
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
        let p = std::env::temp_dir().join(format!("ubel-ptr-{}-{tag}", std::process::id()));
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

const BUFFERS_C: &str = r#"#include <stddef.h>
#include <stdint.h>
int32_t c_is_null(const void *p) { return p == NULL; }
void c_fill(uint32_t *out, size_t n) { for (size_t i = 0; i < n; i++) out[i] = (uint32_t)(i * 3 + 1); }
int64_t c_count_or_fill(uint32_t *out, size_t capacity) {
    if (out == NULL) return 4;
    for (size_t i = 0; i < capacity && i < 4; i++) out[i] = (uint32_t)(100 + i);
    return 4;
}
"#;

const BUFFERS_UBL: &str = r#"extern fn c_is_null(p: Ptr<u32>) i32
extern fn c_fill(out: Ptr<u32>, n: usize)
extern fn c_count_or_fill(out: Ptr<u32>, capacity: usize) i64

fn main() void {
    let none: List<u32> = List.new()
    let buf: List<u32> = List.new()
    for i in 0 .. 4 {
        buf.push(0 as u32)
    }
    unsafe {
        println(none.as_ptr().is_null(), c_is_null(none.as_ptr()))
        println((0 as Ptr<u32>).is_null(), c_is_null(0 as Ptr<u32>))
        println(buf.as_ptr().is_null(), c_is_null(buf.as_ptr()))
        c_fill(buf.as_ptr(), buf.len() as usize)
        println(buf[0], buf[1], buf[2], buf[3])
        let n = c_count_or_fill(none.as_ptr(), 0)
        println(n)
        let again = c_count_or_fill(buf.as_ptr(), buf.len() as usize)
        println(again, buf[0], buf[3])
    }
}
"#;

const BUFFERS_OUT: &str = "true 1\ntrue 1\nfalse 0\n1 4 7 10\n4\n4 100 103\n";

#[test]
fn c_fills_a_list_and_sees_null_for_an_empty_list_and_for_zero() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("buf");
    let obj = c_object(&scratch, &[], BUFFERS_C);
    let out = build_and_run(&scratch, "buf", BUFFERS_UBL, &[], &obj);
    assert!(out.status.success(), "{:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), BUFFERS_OUT);
}

#[test]
fn c_fills_a_list_at_32_bits_too() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("buf32");
    if !can_run_32_bit(&scratch) {
        eprintln!("skipped: this machine cannot build and run a 32-bit program");
        return;
    }
    let obj = c_object(&scratch, &["-m32"], BUFFERS_C);
    let out = build_and_run(&scratch, "buf32", BUFFERS_UBL, &["-m32"], &obj);
    assert!(out.status.success(), "{:?} {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), BUFFERS_OUT);
}
