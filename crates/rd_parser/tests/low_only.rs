//! FFI is LOW only (docs/FFI_LOW_ONLY.md, decision D31): an `extern fn` may be named, and a value of type `Ptr<T>` may
//! exist, only inside a `@tier(low)` function. The two refusals are TIER-019 (an extern) and TIER-020 (a pointer).
//! What stays allowed is pinned as hard as what is refused: an `extern type` handle is a plain value in every tier, a
//! LOW function that wraps a call may be called from every tier, and a type that merely contains a pointer may be named
//! anywhere (it cannot be filled outside LOW).

use ubel_stratum_rd::check_source;

const EXTERNS: &str = "extern fn labs(x: i64) i64\nsafe extern fn cbrt(x: f64) f64\nextern type Counter\nextern fn c_new(start: i64) Counter\n\n";

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

/// `body` as the statements of a HIGH `main`, after the externs.
fn in_high_main(body: &str) -> String {
    format!("{EXTERNS}fn main() void {{\n{body}\n}}\n")
}

// -- TIER-019: an extern named outside LOW -----------------------------------------------------------------

#[test]
fn an_extern_call_in_a_high_function_is_refused_once() {
    assert_eq!(codes(&in_high_main("    println(unsafe { labs(-3) })")), vec!["TIER-019"]);
}

#[test]
fn a_safe_extern_is_not_exempt() {
    // Safe to call with any arguments is not the same as allowed outside LOW.
    assert_eq!(codes(&in_high_main("    println(cbrt(27.0 as f64))")), vec!["TIER-019"]);
}

#[test]
fn a_mid_function_is_refused_too() {
    let src = format!("{EXTERNS}@tier(mid)\nfn twice() i64 {{\n    return unsafe {{ labs(-1) }}\n}}\n\nfn main() void {{\n    println(twice())\n}}\n");
    assert_eq!(codes(&src), vec!["TIER-019"]);
}

#[test]
fn a_closure_has_the_tier_of_the_function_it_is_written_in() {
    assert_eq!(codes(&in_high_main("    let f = unsafe { fn(x: i64) labs(x) }\n    println(f(-1))")), vec!["TIER-019"]);
}

#[test]
fn every_mention_counts_not_only_a_call() {
    // A pipe stage is a call written without parentheses; the rule would be easy to walk around otherwise.
    assert_eq!(codes(&in_high_main("    let n = 3\n    let a = unsafe { n |> labs }\n    println(a)")), vec!["TIER-019"]);
}

#[test]
fn the_unsafe_rule_and_this_rule_are_separate() {
    // Outside unsafe and outside LOW: both are reported, the unsafe rule first.
    assert_eq!(codes(&in_high_main("    let a = labs(-3)\n    println(a)")), vec!["TIER-018", "TIER-019"]);
}

#[test]
fn a_low_function_may_name_every_extern() {
    let src = format!("{EXTERNS}@tier(low)\nfn all() i64 {{\n    let a = unsafe {{ labs(-3) }}\n    let b = cbrt(27.0 as f64)\n    println(b)\n    return a\n}}\n\nfn main() void {{\n    println(all())\n}}\n");
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn a_low_function_may_be_called_from_every_tier() {
    let src = format!(
        "{EXTERNS}@tier(low)\nfn wrapped() i64 {{\n    return unsafe {{ labs(-1) }}\n}}\n\n@tier(mid)\nfn from_mid() i64 {{\n    return wrapped()\n}}\n\nfn main() void {{\n    println(wrapped(), from_mid())\n}}\n"
    );
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn a_tier_block_makes_the_functions_inside_it_low() {
    // The engine demo groups its wrappers this way: one `@tier(low) { ... }` around them, and a HIGH `main` outside.
    let src = format!(
        "{EXTERNS}@tier(low) {{\n    fn make() Counter {{\n        return unsafe {{ c_new(1) }}\n    }}\n\n    fn abs3() i64 {{\n        return unsafe {{ labs(-3) }}\n    }}\n}}\n\nfn main() void {{\n    let c = make()\n    println(abs3(), c == c)\n}}\n"
    );
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn a_handle_is_a_plain_value_in_every_tier() {
    // Only the calls and the pointers are LOW-only: HIGH and MID code may hold, pass and compare a handle.
    let src = format!(
        "{EXTERNS}@tier(low)\nfn make() Counter {{\n    return unsafe {{ c_new(1) }}\n}}\n\nfn pass(c: Counter) Counter {{\n    return c\n}}\n\n@tier(mid)\nfn keep(c: Counter) Counter {{\n    return c\n}}\n\nfn main() void {{\n    let c = make()\n    let d = keep(pass(c))\n    println(c == d, c as usize != 0)\n}}\n"
    );
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn the_message_names_the_function_and_the_way_out() {
    let report = check_source(&in_high_main("    println(unsafe { labs(-3) })"));
    let d = report.diagnostics.iter().find(|d| d.code == "TIER-019").expect("TIER-019");
    assert!(d.message.contains("`labs`") && d.message.contains("@tier(low)") && d.message.contains("@tier(high)"), "{}", d.message);
}

// -- TIER-020: a pointer outside LOW -------------------------------------------------------------------------

#[test]
fn a_c_string_literal_in_a_high_function_is_refused_once() {
    // The pointer is used twice; the second use is the same mistake and stays quiet.
    assert_eq!(codes(&in_high_main("    let p = c\"hi\"\n    println(p.is_null())")), vec!["TIER-020"]);
}

#[test]
fn as_ptr_in_a_high_function_is_refused() {
    let body = "    let xs: List<u8> = List.new()\n    let p = xs.as_ptr()\n    let q = p\n    println(q.is_null())";
    assert_eq!(codes(&in_high_main(body)), vec!["TIER-020"]);
}

#[test]
fn a_cast_to_a_pointer_in_a_high_function_is_refused() {
    assert_eq!(codes(&in_high_main("    let p = 0 as Ptr<u8>\n    println(1)")), vec!["TIER-020"]);
}

#[test]
fn a_pointer_in_the_signature_of_a_function_that_is_not_low_is_refused() {
    for sig in ["fn f(p: Ptr<u8>) void {\n    println(1)\n}", "fn f(p: Ptr<u8>?) void {\n    println(1)\n}", "fn f() Ptr<u8> {\n    return 0 as Ptr<u8>\n}"] {
        // A function with such a signature could never be called: no pointer exists outside LOW. One report for the
        // function, not one for the signature and one for the body.
        assert_eq!(codes(&format!("{sig}\n\nfn main() void {{\n    println(2)\n}}\n")), vec!["TIER-020"], "{sig}");
    }
}

#[test]
fn each_function_reports_its_own_pointer_once() {
    let src = "fn a() void {\n    println(c\"a\".is_null())\n}\n\nfn b() void {\n    println(c\"b\".is_null())\n}\n\nfn main() void {\n    a()\n    b()\n}\n";
    assert_eq!(codes(src), vec!["TIER-020", "TIER-020"]);
}

#[test]
fn the_same_code_in_a_low_function_is_fine() {
    let src = "@tier(low)\nfn f(p: Ptr<u8>, q: Ptr<u8>?) Ptr<u8> {\n    let z = 0 as Ptr<u8>\n    println(c\"hi\".is_null(), z.is_null(), p.is_null())\n    return z\n}\n\n@tier(low)\nfn g(xs: List<u8>) bool {\n    return xs.as_ptr().is_null()\n}\n\nfn main() void {\n    let xs: List<u8> = List.new()\n    println(g(xs))\n}\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn a_type_that_only_contains_a_pointer_may_be_named_anywhere() {
    // It cannot be filled outside LOW, so naming it does no harm (and a LOW function may take one).
    let src = "struct Slot {\n    p: Ptr<u8>\n    n: int\n}\n\n@tier(low)\nfn count(ps: List<Ptr<u8>>) int {\n    return ps.len()\n}\n\nfn main() void {\n    let ps: List<Ptr<u8>> = List.new()\n    println(count(ps))\n}\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn the_message_says_what_a_pointer_may_do() {
    let report = check_source(&in_high_main("    let p = c\"hi\"\n    println(p.is_null())"));
    let d = report.diagnostics.iter().find(|d| d.code == "TIER-020").expect("TIER-020");
    assert!(d.message.contains("`Ptr<u8>`") && d.message.contains("@tier(low)") && d.message.contains("@tier(high)"), "{}", d.message);
}
