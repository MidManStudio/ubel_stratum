//! Struct values move in LOW (D32.2, slice S2b; provisional, docs/LOW_DESIGN.md). A struct that is not marked `@copy`
//! moves when it is bound to another name, passed by value or given back, and a use after that is MOVE-001, the same
//! code as for a `Unique`. The move checker finds such values from sema's inferred types (a literal, a call result, a
//! by-value parameter), not from how the code looks. What is NOT a move is pinned as hard as what is: a field read, a
//! borrow, a `@copy` struct, a reference parameter, and any function that is not LOW.

use ubel_stratum_rd::check_source;

const V: &str = "struct V {\n    x: int\n    y: int\n}\n";
const MAIN: &str = "\nfn main() void {\n    println(1)\n}\n";

fn codes(src: &str) -> Vec<&'static str> {
    check_source(&format!("{src}{MAIN}")).diagnostics.iter().map(|d| d.code).collect()
}

fn with_v(body: &str) -> String {
    format!("{V}\n{body}")
}

fn with_copy_v(body: &str) -> String {
    format!("@copy\n{V}\n{body}")
}

const TWICE: &str = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let b = a\n    let c = a\n    return b.x + c.x\n}\n";

// -- A moved struct is not usable again -------------------------------------------------------------------------------------

#[test]
fn binding_a_struct_twice_is_a_use_after_move() {
    assert_eq!(codes(&with_v(TWICE)), vec!["MOVE-001"]);
}

#[test]
fn one_move_is_fine() {
    let body = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let b = a\n    return b.x\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn a_copy_struct_can_be_bound_twice() {
    assert_eq!(codes(&with_copy_v(TWICE)), Vec::<&str>::new());
}

#[test]
fn passing_a_struct_by_value_twice_is_a_use_after_move() {
    let body = "@tier(low) {\n    fn eat(p: V) int {\n        return p.x\n    }\n\n    fn run() int {\n        let a = V { x = 1, y = 2 }\n        let n = eat(a)\n        let m = eat(a)\n        return n + m\n    }\n}\n";
    assert_eq!(codes(&with_v(body)), vec!["MOVE-001"]);
    assert_eq!(codes(&with_copy_v(body)), Vec::<&str>::new());
}

#[test]
fn a_by_value_parameter_is_tracked_too() {
    let body = "@tier(low)\nfn twice(p: V) int {\n    let a = p\n    let b = p\n    return a.x + b.x\n}\n";
    assert_eq!(codes(&with_v(body)), vec!["MOVE-001"]);
    assert_eq!(codes(&with_copy_v(body)), Vec::<&str>::new());
}

#[test]
fn a_struct_that_comes_from_a_call_is_tracked_by_its_type() {
    let body = "@tier(low) {\n    fn make() V {\n        return V { x = 1, y = 2 }\n    }\n\n    fn run() int {\n        let a = make()\n        let b = a\n        let c = a\n        return b.x + c.x\n    }\n}\n";
    assert_eq!(codes(&with_v(body)), vec!["MOVE-001"]);
}

#[test]
fn moving_in_every_loop_iteration_is_a_use_after_move() {
    let body = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let mut i = 0\n    while i < 3 {\n        let b = a\n        i += 1\n    }\n    return i\n}\n";
    assert_eq!(codes(&with_v(body)), vec!["MOVE-001"]);
}

#[test]
fn a_fresh_value_assigned_before_the_second_use_clears_the_move() {
    let body = "@tier(low)\nfn run() int {\n    let mut a = V { x = 1, y = 2 }\n    let b = a\n    a = V { x = 3, y = 4 }\n    let c = a\n    return b.x + c.x\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn reading_a_field_after_the_move_is_a_use_after_move() {
    let body = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let b = a\n    return a.x + b.y\n}\n";
    assert_eq!(codes(&with_v(body)), vec!["MOVE-001"]);
}

#[test]
fn the_diagnostic_says_how_to_get_out() {
    let report = check_source(&format!("{}{MAIN}", with_v(TWICE)));
    let d = &report.diagnostics[0];
    assert_eq!(d.code, "MOVE-001");
    assert_eq!(d.message, "use of `a` after it was already moved");
    let hint = d.suggestion.as_deref().expect("a hint");
    assert!(hint.contains("mark the struct `@copy`"), "the struct hint names `@copy`: {hint}");
    assert!(!hint.contains("Unique"), "and is not the `Unique` hint: {hint}");
}

// -- What is not a move --------------------------------------------------------------------------------------------------

#[test]
fn reading_fields_never_moves_the_struct() {
    // Separate statements: a move only counts against a later statement, so one expression would prove nothing.
    let body = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let p = a.x\n    let q = a.y\n    let r = a.x\n    return p + q + r\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn a_field_write_never_moves_the_struct() {
    let body = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    a.x = 5\n    a.y += 1\n    return a.x + a.y\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn borrowing_is_not_moving() {
    let body = "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let r = &a\n    let s = &a\n    return r.x + s.y\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn a_reference_parameter_is_never_tracked() {
    let body = "@tier(low)\nfn look(p: &V) int {\n    let a = p\n    let b = p\n    return a.x + b.y\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn a_function_that_is_not_low_is_not_checked() {
    let body = "fn run() int {\n    let a = V { x = 1, y = 2 }\n    let b = a\n    let c = a\n    return b.x + c.x\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
    let mid = "@tier(mid)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let b = a\n    let c = a\n    return b.x + c.x\n}\n";
    assert_eq!(codes(&with_v(mid)), Vec::<&str>::new());
}

#[test]
fn a_local_that_is_not_a_struct_is_not_tracked() {
    let body = "@tier(low)\nfn run() int {\n    let a = 5\n    let b = a\n    let c = a\n    return b + c\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn a_name_that_also_names_something_else_in_the_function_is_left_alone() {
    // `a` is a struct in the first block and an int in the second: tracking by name would flag the ints.
    let body = "@tier(low)\nfn run() int {\n    let mut t = 0\n    if t == 0 {\n        let a = V { x = 1, y = 2 }\n        t = a.x\n    }\n    if t == 1 {\n        let a = 5\n        let b = a\n        let c = a\n        t = b + c\n    }\n    return t\n}\n";
    assert_eq!(codes(&with_v(body)), Vec::<&str>::new());
}

#[test]
fn unique_tracking_is_unchanged() {
    let body = "@tier(low)\nfn run() int {\n    let a = Unique.new(5)\n    let b = a\n    let c = a\n    return 0\n}\n";
    assert_eq!(codes(body), vec!["MOVE-001"]);
    let report = check_source(&format!("{body}{MAIN}"));
    let hint = report.diagnostics[0].suggestion.as_deref().expect("a hint");
    assert!(hint.contains("Unique<T>"), "a `Unique` keeps its own hint: {hint}");
}

#[test]
fn a_local_of_an_enum_type_is_not_tracked() {
    let src = "enum Light {\n    Red\n    Green\n}\n\n@tier(low)\nfn run() int {\n    let a = Light.Red\n    let b = a\n    let c = a\n    return 0\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}
