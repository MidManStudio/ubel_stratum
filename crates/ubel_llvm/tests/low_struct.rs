//! Struct values in LOW (D32, slice S1; provisional). A struct literal in a `@tier(low)` function is a slot in that
//! function's stack frame (an `alloca` in the entry block, so a literal in a loop reuses one slot). A struct value is
//! still a pointer, as in HIGH and MID. A LOW function that gives a struct back fills in an object its caller provides
//! (the hidden first parameter `%sret`): a GC object when HIGH calls it, a slot of the caller's frame when LOW does.
//! What this slice refuses is what could leave a pointer into a slot that is gone or reused: assigning a struct value,
//! a struct-typed field in a LOW literal, and a LOW closure that gives a struct back. The IR tests need no C compiler;
//! the build-and-run tests need one (skipped without, like build.rs; `UBEL_REQUIRE_CC=1` makes that a failure).

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use ubel_llvm::driver::{self, BuildOptions, OptLevel};
use ubel_llvm::target::Target;

const T32: Target = Target { ptr_bits: 32, long_bits: 32 };
const T64: Target = Target { ptr_bits: 64, long_bits: 64 };

const V: &str = "struct V {\n    x: int\n    y: int\n}\n";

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

/// The text of the function `@ubel_<name>` in the IR, from its `define` line to the closing brace.
fn function_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let key = format!("@ubel_{name}(");
    let mut from = 0;
    while let Some(at) = ir[from..].find("define ") {
        let start = from + at;
        let line_end = ir[start..].find('\n').map(|n| start + n).unwrap_or(ir.len());
        if ir[start..line_end].contains(&key) {
            let end = ir[start..].find("\n}\n").expect("the end of the function") + start;
            return &ir[start..end];
        }
        from = line_end;
    }
    panic!("no function {name} in {ir}");
}

fn make_program() -> String {
    format!(
        "{V}\n@tier(low)\nfn make(a: int) V {{\n    return V {{ x = a, y = a + 1 }}\n}}\n\nfn main() void {{\n    let v = make(2)\n    println(v.x + v.y)\n}}\n"
    )
}

// -- The shape of the IR -------------------------------------------------------------------------------------------------

#[test]
fn a_struct_literal_in_a_low_function_is_a_slot_of_its_frame() {
    let source = format!(
        "{V}\n@tier(low)\nfn run(a: int) int {{\n    let p = V {{ x = a, y = 1 }}\n    return p.x + p.y\n}}\n\nfn main() void {{\n    println(run(1))\n}}\n"
    );
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "run");
    assert!(body.contains("alloca %struct.V, align 16"), "{body}");
    assert!(!body.contains("ubel_gc_alloc"), "a LOW function allocates nothing: {body}");
    assert!(!body.contains("ubel_sz.V"), "no size helper is called for a frame slot: {body}");
}

#[test]
fn the_slot_is_an_entry_block_alloca_so_a_literal_in_a_loop_does_not_grow_the_stack() {
    let source = format!(
        "{V}\n@tier(low)\nfn run(n: int) int {{\n    let mut t = 0\n    for i in 0 .. n {{\n        let v = V {{ x = i, y = 1 }}\n        t += v.x + v.y\n    }}\n    return t\n}}\n\nfn main() void {{\n    println(run(3))\n}}\n"
    );
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "run");
    let slot = body.find("alloca %struct.V").expect("a slot");
    let first_branch = body.find("br ").expect("a branch");
    assert!(slot < first_branch, "the slot must be in the entry block, before the loop: {body}");
    assert_eq!(body.matches("alloca %struct.V").count(), 1, "{body}");
}

#[test]
fn a_low_function_that_gives_a_struct_back_takes_the_object_from_its_caller() {
    let ir = ir_for(&make_program(), &T64);
    let body = function_body(&ir, "make");
    assert!(body.starts_with("define ptr @ubel_make(ptr %sret, i64 %.arg0)"), "{body}");
    assert!(body.contains("call void @llvm.memmove.p0.p0.i64(ptr %sret, ptr %lowobj."), "{body}");
    assert!(body.contains("ret ptr %sret"), "{body}");
    assert_eq!(ir.matches("declare void @llvm.memmove.p0.p0.i64").count(), 1, "declared once");
}

#[test]
fn a_high_caller_allocates_the_object_that_a_low_function_fills_in() {
    let ir = ir_for(&make_program(), &T64);
    let body = function_body(&ir, "main");
    let alloc = body.find("GC allocation of V").expect("the GC object for the result");
    let call = body.find("call ptr @ubel_make(ptr %").expect("the call with the object as first argument");
    assert!(alloc < call, "the object is allocated before the call: {body}");
}

#[test]
fn a_low_caller_gives_its_callee_a_slot_of_its_own_frame() {
    let source = format!(
        "{V}\n@tier(low) {{\n    fn make(a: int) V {{\n        return V {{ x = a, y = 1 }}\n    }}\n\n    fn outer(a: int) int {{\n        let v = make(a)\n        return v.x + v.y\n    }}\n}}\n\nfn main() void {{\n    println(outer(4))\n}}\n"
    );
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "outer");
    assert!(body.contains("call ptr @ubel_make(ptr %lowobj."), "{body}");
    assert!(!body.contains("ubel_gc_alloc"), "{body}");
}

#[test]
fn code_that_has_no_low_struct_is_unchanged() {
    let source = format!("{V}\nfn make(a: int) V {{\n    return V {{ x = a, y = 1 }}\n}}\n\nfn main() void {{\n    let v = make(2)\n    println(v.x)\n}}\n");
    let ir = ir_for(&source, &T64);
    assert!(!ir.contains("sret"), "{ir}");
    assert!(!ir.contains("memmove"), "{ir}");
    assert!(!ir.contains("lowobj"), "{ir}");
}

#[test]
fn the_same_shape_at_32_bits() {
    let ir = ir_for(&make_program(), &T32);
    let body = function_body(&ir, "make");
    assert!(body.contains("ret ptr %sret"), "{body}");
    assert!(body.contains("alloca %struct.V, align 16"), "{body}");
}

#[test]
fn a_struct_parameter_can_be_written_through_in_low_as_everywhere() {
    let source = format!("{V}\n@tier(low)\nfn bump(v: V) {{\n    v.x += 1\n}}\n\nfn main() void {{\n    let v = V {{ x = 1, y = 2 }}\n    bump(v)\n    println(v.x)\n}}\n");
    ir_for(&source, &T64);
}

#[test]
fn a_struct_with_a_string_field_has_the_mask_on_the_object_the_high_caller_makes() {
    let source = "struct Tag {\n    id: int\n    label: string\n}\n\n@tier(low)\nfn tag(id: int, label: string) Tag {\n    return Tag { id = id, label = label }\n}\n\nfn main() void {\n    let t = tag(1, \"a\")\n    println(t.id)\n}\n";
    let ir = ir_for(source, &T64);
    let body = function_body(&ir, "main");
    assert!(body.contains("ubel_mask.Tag"), "the GC object that LOW fills in is traced by its mask: {body}");
}

#[test]
fn a_closure_in_a_low_function_does_not_change_how_the_function_gives_its_struct_back() {
    let source = format!(
        "{V}\n@tier(low)\nfn build(a: int) V {{\n    let g = fn(k: int) k + 1\n    return V {{ x = g(a), y = 2 }}\n}}\n\nfn main() void {{\n    let v = build(4)\n    println(v.x)\n}}\n"
    );
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "build");
    assert!(body.starts_with("define ptr @ubel_build(ptr %sret"), "{body}");
    assert!(body.contains("ret ptr %sret"), "{body}");
    assert!(!body.contains("ret ptr %lowobj"), "a pointer into this frame must never be returned: {body}");
}

// -- What is refused -----------------------------------------------------------------------------------------------------

#[test]
fn assigning_a_struct_value_in_low_is_refused() {
    let source = format!(
        "{V}\n@tier(low)\nfn run(a: int) int {{\n    let mut p = V {{ x = a, y = 1 }}\n    p = V {{ x = a + 1, y = 2 }}\n    return p.x\n}}\n\nfn main() void {{\n    println(run(1))\n}}\n"
    );
    not_supported(&source, "assigning a struct value in `@tier(low)`");
}

#[test]
fn storing_a_struct_value_in_a_field_in_low_is_refused() {
    let source = "struct In {\n    a: int\n}\n\nstruct Out {\n    i: In\n}\n\n@tier(low)\nfn set(o: Out, i: In) {\n    o.i = i\n}\n\nfn main() void {\n    let o = Out { i = In { a = 1 } }\n    set(o, In { a = 2 })\n    println(o.i.a)\n}\n";
    not_supported(source, "assigning a struct value in `@tier(low)`");
}

#[test]
fn a_struct_typed_field_in_a_low_literal_is_refused() {
    let source = "struct In {\n    a: int\n}\n\nstruct Out {\n    i: In\n}\n\n@tier(low)\nfn run(a: int) int {\n    let o = Out { i = In { a = a } }\n    return o.i.a\n}\n\nfn main() void {\n    println(run(1))\n}\n";
    not_supported(source, "a struct-typed field in a struct literal in `@tier(low)`");
}

#[test]
fn a_low_closure_that_gives_a_struct_back_is_refused() {
    let source = format!(
        "{V}\n@tier(low)\nfn make(a: int) V {{\n    return V {{ x = a, y = 1 }}\n}}\n\n@tier(low)\nfn run(a: int) int {{\n    let f = fn(k: int) make(k)\n    let v = f(a)\n    return v.x\n}}\n\nfn main() void {{\n    println(run(1))\n}}\n"
    );
    not_supported(&source, "a closure that gives back a struct in `@tier(low)`");
}

#[test]
fn a_high_closure_that_gives_a_struct_back_is_still_fine() {
    let source = format!(
        "{V}\nfn main() void {{\n    let f = fn(k: int) V {{ x = k, y = 1 }}\n    let v = f(3)\n    println(v.x)\n}}\n"
    );
    // The closure form is only checked to be outside this slice's refusal: it either compiles or is refused for
    // a reason that is not LOW's.
    match ubel_llvm::compile(&source) {
        Ok(_) => {}
        Err(e) => assert!(!e.to_string().contains("@tier(low)"), "{e}"),
    }
}

#[test]
fn other_allocation_in_low_is_still_refused() {
    let source = "@tier(low)\nfn run(a: int) string {\n    return \"x\" + \"y\"\n}\n\nfn main() void {\n    println(run(1))\n}\n";
    let msg = refusal(source);
    assert!(msg.contains("not supported yet"), "{msg}");
}

#[test]
fn a_copy_struct_is_accepted_and_is_still_just_a_pointer_until_copying_is_built() {
    let source = "@copy\nstruct V {\n    x: int\n    y: int\n}\n\n@tier(low)\nfn run(a: int) int {\n    let v = V { x = a, y = 1 }\n    return v.x + v.y\n}\n\nfn main() void {\n    println(run(1))\n}\n";
    let ir = ir_for(source, &T64);
    let body = function_body(&ir, "run");
    assert!(body.contains("alloca %struct.V, align 16"), "{body}");
}

#[test]
fn another_attribute_on_a_struct_is_still_refused() {
    let source = "@doc(\"a vector\")\nstruct V {\n    x: int\n}\n\nfn main() void {\n    let v = V { x = 1 }\n    println(v.x)\n}\n";
    not_supported(source, "attributes on structs");
}

// -- `@copy` structs are copied (D32.2, S2d) -----------------------------------------------------------------------------

const COPY_V: &str = "@copy\nstruct V {\n    x: int\n    y: int\n}\n";

#[test]
fn a_copy_struct_handed_to_a_low_function_from_high_is_copied_first() {
    let source = format!("{COPY_V}\n@tier(low)\nfn bump(v: V) int {{\n    v.x += 1\n    return v.x\n}}\n\nfn main() void {{\n    let a = V {{ x = 1, y = 2 }}\n    println(bump(a))\n}}\n");
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "main");
    let copy = body.find("llvm.memmove").expect("a copy before the call");
    let call = body.find("@ubel_bump(ptr %lowobj.").expect("the callee gets the copy, a slot of the caller's frame");
    assert!(copy < call, "{body}");
}

#[test]
fn a_struct_that_is_not_copy_is_passed_as_it_is() {
    let source = format!("{V}\n@tier(low)\nfn bump(v: V) int {{\n    v.x += 1\n    return v.x\n}}\n\nfn main() void {{\n    let a = V {{ x = 1, y = 2 }}\n    println(bump(a))\n}}\n");
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "main");
    assert!(!body.contains("llvm.memmove"), "{body}");
}

#[test]
fn binding_a_copy_struct_in_low_copies_it() {
    let source = format!("{COPY_V}\n@tier(low)\nfn run() int {{\n    let a = V {{ x = 1, y = 2 }}\n    let b = a\n    b.x = 9\n    return a.x * 10 + b.x\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "run");
    assert_eq!(body.matches("alloca %struct.V").count(), 2, "the literal and the copy: {body}");
    assert_eq!(body.matches("call void @llvm.memmove").count(), 1, "{body}");
}

#[test]
fn a_literal_and_a_call_result_are_not_copied_again() {
    let source = format!("{COPY_V}\n@tier(low) {{\n    fn make() V {{\n        return V {{ x = 1, y = 2 }}\n    }}\n\n    fn run() int {{\n        let a = V {{ x = 3, y = 4 }}\n        let b = make()\n        return a.x + b.x\n    }}\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "run");
    assert!(!body.contains("llvm.memmove"), "{body}");
}

#[test]
fn assigning_a_copy_struct_to_a_local_in_low_copies_into_it() {
    let source = format!("{COPY_V}\n@tier(low)\nfn run() int {{\n    let q = V {{ x = 5, y = 6 }}\n    let mut p = V {{ x = 1, y = 1 }}\n    p = q\n    q.x = 50\n    return p.x * 100 + q.x\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "run");
    assert!(body.contains("load ptr, ptr %"), "the variable's own slot is loaded: {body}");
    assert_eq!(body.matches("call void @llvm.memmove").count(), 1, "{body}");
}

#[test]
fn assigning_a_copy_struct_to_a_field_is_still_refused() {
    let source = format!("{COPY_V}\nstruct Out {{\n    i: V\n}}\n\n@tier(low)\nfn set(o: Out, i: V) {{\n    o.i = i\n}}\n\nfn main() void {{\n    let o = Out {{ i = V {{ x = 1, y = 2 }} }}\n    set(o, V {{ x = 3, y = 4 }})\n    println(o.i.x)\n}}\n");
    not_supported(&source, "assigning a struct value in `@tier(low)`");
}

#[test]
fn a_short_declaration_of_a_copy_struct_in_low_copies_it() {
    let source = format!("{COPY_V}\n@tier(low)\nfn run() int {{\n    let a = V {{ x = 1, y = 2 }}\n    b := a\n    b.x = 9\n    return a.x * 10 + b.x\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    let ir = ir_for(&source, &T64);
    let body = function_body(&ir, "run");
    assert_eq!(body.matches("call void @llvm.memmove").count(), 1, "{body}");
}

const READ_OUT_UBL: &str = "@copy\nstruct V {\n    x: int\n    y: int\n}\n\nstruct Out {\n    i: V\n}\n\n@tier(low)\nfn get(o: Out) V {\n    return o.i\n}\n\nfn main() void {\n    let o = Out { i = V { x = 1, y = 2 } }\n    let c = get(o)\n    c.x = 50\n    println(o.i.x)\n    println(c.x)\n}\n";

#[test]
fn a_copy_struct_read_out_of_another_struct_and_given_back_is_a_copy_natively_too() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("readout");
    for (opt, name) in [(OptLevel::O0, "ro0"), (OptLevel::O2, "ro2")] {
        let exe = build(&scratch, name, READ_OUT_UBL, opt, &[]);
        assert_eq!(stdout(&run_with(&exe, None)), "1\n50\n", "{name}");
    }
}

const COPY_EXAMPLE: &str = include_str!("../examples/64_low_copy.ubl");
const COPY_EXAMPLE_OUT: &str = "bump: 2 1\ntwice: 202\nalias: 19\nassign: 550\nreturned: 330\nfrom high: 1 7\nhigh shares: 40 40\n";

#[test]
fn copy_structs_are_copied_by_the_native_build() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("copyex");
    for (opt, name) in [(OptLevel::O0, "copy0"), (OptLevel::O2, "copy2")] {
        let exe = build(&scratch, name, COPY_EXAMPLE, opt, &[]);
        for stress in [None, Some("1"), Some("3")] {
            assert_eq!(stdout(&run_with(&exe, stress)), COPY_EXAMPLE_OUT, "{name} stress {stress:?}");
        }
    }
    if can_run_32_bit(&scratch) {
        let exe = build(&scratch, "copy32", COPY_EXAMPLE, OptLevel::O0, &["-m32"]);
        assert_eq!(stdout(&run_with(&exe, None)), COPY_EXAMPLE_OUT, "32 bits");
    }
}

// -- Build and run -------------------------------------------------------------------------------------------------------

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
        let p = std::env::temp_dir().join(format!("ubel-lowstruct-{}-{tag}", std::process::id()));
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

fn run_with(exe: &PathBuf, stress: Option<&str>) -> Output {
    let mut c = Command::new(exe);
    if let Some(s) = stress {
        c.env("UBEL_GC_STRESS", s);
    }
    c.output().unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()))
}

fn stdout(o: &Output) -> String {
    assert!(o.status.success(), "the program failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

const TAG_UBL: &str = r#"struct Tag {
    id: int
    label: string
}

@tier(low)
fn tag(id: int, label: string) Tag {
    return Tag { id = id, label = label }
}

fn main() void {
    let t = tag(7, "seven".to_upper())
    let mut junk = 0
    for i in 0 .. 50 {
        let s = "junk".to_upper()
        junk += s.len()
    }
    println($"{t.id} {t.label} {junk}")
}
"#;

#[test]
fn a_struct_with_a_gc_string_given_back_by_low_survives_collections() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("tag");
    for (opt, name) in [(OptLevel::O0, "tag0"), (OptLevel::O2, "tag2")] {
        let exe = build(&scratch, name, TAG_UBL, opt, &[]);
        for stress in [None, Some("1"), Some("2"), Some("3"), Some("7")] {
            assert_eq!(stdout(&run_with(&exe, stress)), "7 SEVEN 200\n", "{name} stress {stress:?}");
        }
    }
    if can_run_32_bit(&scratch) {
        let exe = build(&scratch, "tag32", TAG_UBL, OptLevel::O0, &["-m32"]);
        for stress in [None, Some("1"), Some("3")] {
            assert_eq!(stdout(&run_with(&exe, stress)), "7 SEVEN 200\n", "32 bits, stress {stress:?}");
        }
    }
}

const LOOP_UBL: &str = r#"struct V {
    x: int
    y: int
}

@tier(low)
fn run(n: int) int {
    let mut t = 0
    for i in 0 .. n {
        let v = V { x = i, y = 1 }
        t += v.x + v.y
    }
    return t
}

fn main() void {
    println(run(2000000))
}
"#;

#[cfg(unix)]
#[test]
fn a_literal_in_a_hot_loop_does_not_grow_the_stack() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("loop");
    // At -O0 every slot stays a real stack slot. A 512 KB stack holds 2 million 16-byte objects 64 times over
    // only if they were one slot reused; an `alloca` inside the loop would overflow it.
    let exe = build(&scratch, "loop0", LOOP_UBL, OptLevel::O0, &[]);
    let o = Command::new("sh")
        .arg("-c")
        .arg(format!("ulimit -s 512 && exec '{}'", exe.display()))
        .output()
        .expect("sh runs");
    assert_eq!(stdout(&o), "2000001000000\n");
}

const CHAIN_UBL: &str = r#"struct V {
    x: int
    y: int
}

@tier(low) {
    fn add(a: V, b: V) V {
        return V { x = a.x + b.x, y = a.y + b.y }
    }

    fn chain(n: int) V {
        if n == 0 {
            return V { x = 0, y = 1 }
        }
        let prev = chain(n - 1)
        return add(prev, V { x = 1, y = n })
    }
}

fn main() void {
    let c = chain(6)
    println($"{c.x} {c.y}")
}
"#;

#[test]
fn recursion_gives_each_result_back_through_the_callers_slot() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("chain");
    for (opt, name) in [(OptLevel::O0, "chain0"), (OptLevel::O2, "chain2")] {
        let exe = build(&scratch, name, CHAIN_UBL, opt, &[]);
        assert_eq!(stdout(&run_with(&exe, None)), "6 22\n", "{name}");
    }
    if can_run_32_bit(&scratch) {
        let exe = build(&scratch, "chain32", CHAIN_UBL, OptLevel::O0, &["-m32"]);
        assert_eq!(stdout(&run_with(&exe, None)), "6 22\n", "32 bits");
    }
}

const COPY_UBL: &str = r#"struct V {
    x: int
    y: int
}

@tier(low)
fn same(a: V) V {
    return a
}

fn main() void {
    let a = V { x = 1, y = 2 }
    let c = same(a)
    c.x = 9
    println($"a.x = {a.x}, c.x = {c.x}")
}
"#;

/// Pins the one place S1 differs from the interpreter (docs/LOW_DESIGN.md, "Known differences"): a struct a LOW
/// function gives back is a copy. The interpreter prints `a.x = 9`. S2 (the move rules) changes this test.
#[test]
fn a_struct_given_back_by_low_is_a_copy_until_the_move_rules() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("copy");
    let exe = build(&scratch, "copy", COPY_UBL, OptLevel::O2, &[]);
    assert_eq!(stdout(&run_with(&exe, None)), "a.x = 1, c.x = 9\n");
}

const CLOSURE_UBL: &str = r#"struct V {
    x: int
    y: int
}

@tier(low)
fn build(a: int) V {
    let g = fn(k: int) k + 1
    return V { x = g(a), y = 2 }
}

fn main() void {
    let v = build(4)
    println($"{v.x} {v.y}")
}
"#;

#[test]
fn a_low_function_with_a_closure_still_gives_its_struct_back_through_the_callers_slot() {
    if !have_cc() {
        return;
    }
    let scratch = Scratch::new("closure");
    for (opt, name) in [(OptLevel::O0, "closure0"), (OptLevel::O2, "closure2")] {
        let exe = build(&scratch, name, CLOSURE_UBL, opt, &[]);
        assert_eq!(stdout(&run_with(&exe, None)), "5 2\n", "{name}");
    }
}
