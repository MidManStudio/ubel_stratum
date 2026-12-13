//! What the native backend still refuses about `extern` (docs/FFI_DESIGN.md): every
//! signature type beyond the scalars and handles (slices 2 to 5; `usize` and `isize` are scalars since step 4). A body-less function
//! must never be built as an ordinary function that traps when it is called, so the refusals are pinned here and not
//! only by the `u_extern_*` examples (which the shell scripts sweep, but `cargo test` does not). What does compile is
//! in `extern_calls.rs`.

fn refusal(source: &str) -> String {
    match ubel_llvm::compile(source) {
        Ok(_) => panic!("this extern declaration must not compile yet"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn an_extern_type_declaration_compiles_since_step_5() {
    // It was refused as "extern types" until step 5; the refusals that remain are in `extern_handles.rs`.
    assert!(ubel_llvm::compile("extern type Counter\n\nfn main() void {\n    println(1)\n}\n").is_ok());
}

#[test]
fn a_string_in_an_extern_signature_is_refused() {
    let msg = refusal("extern fn puts(s: string) i32\n\nfn main() void {\n    println(1)\n}\n");
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains("in an extern signature"), "{msg}");
}

#[test]
fn a_string_result_is_refused_too() {
    let msg = refusal("extern fn getenv_like(n: i32) string\n\nfn main() void {\n    println(1)\n}\n");
    assert!(msg.contains("in an extern signature"), "{msg}");
}

#[test]
fn a_list_in_an_extern_signature_is_refused() {
    // The result is `i64`: a plain `int` is refused earlier, by the parser (D15), and that would pass this test by accident.
    let msg = refusal("extern fn sum_all(xs: List<int>) i64\n\nfn main() void {\n    println(1)\n}\n");
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains("in an extern signature"), "{msg}");
}

#[test]
fn usize_and_isize_are_scalars_now() {
    for ty in ["usize", "isize"] {
        let src = format!("extern fn f(x: {ty}) {ty}\n\n@tier(low)\nfn main() void {{\n    let r = unsafe {{ f(1) }}\n    println(r)\n}}\n");
        assert!(ubel_llvm::compile(&src).is_ok(), "{ty} in an extern signature compiles since step 4");
    }
}

#[test]
fn a_program_without_externs_still_compiles() {
    assert!(ubel_llvm::compile("fn main() void {\n    println(1)\n}\n").is_ok());
}
