//! The native backend refuses `extern` declarations until the steps that compile them land
//! (docs/FFI_DESIGN.md, steps 3 and 5). A body-less function must never be built as an ordinary function that
//! traps when it is called, so the refusal is pinned here and not only by the `u_extern_*` examples (which the
//! shell scripts sweep, but `cargo test` does not).

fn refusal(source: &str) -> String {
    match ubel_llvm::compile(source) {
        Ok(_) => panic!("an extern declaration must not compile yet"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn an_extern_fn_is_refused_as_not_supported_yet() {
    let msg = refusal("extern fn labs(x: i64) i64\n\nfn main() void {\n    let v = unsafe { labs(-3) }\n    println(v)\n}\n");
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains("extern functions"), "{msg}");
}

#[test]
fn a_safe_extern_fn_is_refused_too() {
    let msg = refusal("safe extern fn cbrt(x: f64) f64\n\nfn main() void {\n    println(1)\n}\n");
    assert!(msg.contains("extern functions"), "{msg}");
}

#[test]
fn an_extern_type_is_refused_as_not_supported_yet() {
    let msg = refusal("extern type Counter\n\nfn main() void {\n    println(1)\n}\n");
    assert!(msg.contains("not supported yet"), "{msg}");
    assert!(msg.contains("extern types"), "{msg}");
}

#[test]
fn a_program_without_externs_still_compiles() {
    assert!(ubel_llvm::compile("fn main() void {\n    println(1)\n}\n").is_ok());
}
