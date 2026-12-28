//! `Unique<T>` values move in LOW, found from inferred types (D32.3, slice S3a; provisional, docs/LOW_DESIGN.md). The
//! move checker used to recognise a `Unique` only by how a `let` looked (`Unique<..>` annotation or `Unique.new(..)`), so
//! a by-value parameter or a value that came back from a call could be moved twice without a word. Now they are found by
//! their inferred type, like struct values (S2b). What is NOT a move is pinned as hard as what is: a field read, an index,
//! a field write, a borrow, a reference parameter and a `Shared`. Reading two fields of a `Unique` local used to be
//! rejected as a use after move; that is fixed here.

use ubel_stratum_rd::check_source;

const P: &str = r#"struct P {
    x: int
    y: int
}

@tier(low)
fn eat(p: Unique<P>) void {
}

@tier(low)
fn make() Unique<P> {
    return Unique.new(P { x = 1, y = 2 })
}

"#;
const MAIN: &str = "\nfn main() void {\n    println(1)\n}\n";

fn codes(src: &str) -> Vec<&'static str> {
    check_source(&format!("{src}{MAIN}")).diagnostics.iter().map(|d| d.code).collect()
}

fn with_p(body: &str) -> String {
    format!("{P}{body}")
}

const NONE: Vec<&str> = Vec::new();

// -- A moved Unique is not usable again ---------------------------------------------------------------------------------

#[test]
fn a_unique_parameter_moved_twice_is_a_use_after_move() {
    let body = "@tier(low)\nfn twice(p: Unique<P>) void {\n    eat(p)\n    eat(p)\n}\n";
    assert_eq!(codes(&with_p(body)), vec!["MOVE-001"]);
}

#[test]
fn a_unique_parameter_moved_once_is_fine() {
    let body = "@tier(low)\nfn once(p: Unique<P>) void {\n    eat(p)\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn reading_a_field_of_a_moved_parameter_is_a_use_after_move() {
    let body = "@tier(low)\nfn run(p: Unique<P>) int {\n    eat(p)\n    let n = p.x\n    return n\n}\n";
    assert_eq!(codes(&with_p(body)), vec!["MOVE-001"]);
}

#[test]
fn a_unique_that_comes_from_a_call_is_tracked_by_its_type() {
    let body = "@tier(low)\nfn run() void {\n    let q = make()\n    eat(q)\n    eat(q)\n}\n";
    assert_eq!(codes(&with_p(body)), vec!["MOVE-001"]);
}

#[test]
fn a_call_result_moved_once_is_fine() {
    let body = "@tier(low)\nfn run() void {\n    let q = make()\n    eat(q)\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn moving_a_parameter_in_every_loop_iteration_is_a_use_after_move() {
    let body = "@tier(low)\nfn run(p: Unique<P>) void {\n    let mut i = 0\n    while i < 3 {\n        eat(p)\n        i += 1\n    }\n}\n";
    assert_eq!(codes(&with_p(body)), vec!["MOVE-001"]);
}

#[test]
fn moved_on_one_branch_then_used_is_rejected() {
    let body = "@tier(low)\nfn run(p: Unique<P>, c: bool) int {\n    if c {\n        eat(p)\n    }\n    let n = p.x\n    return n\n}\n";
    assert_eq!(codes(&with_p(body)), vec!["MOVE-001"]);
}

#[test]
fn moved_on_one_branch_and_not_used_again_is_fine() {
    // The value is simply freed on the other path (that is what a drop flag is for, S3b).
    let body = "@tier(low)\nfn run(p: Unique<P>, c: bool) void {\n    if c {\n        eat(p)\n    }\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_fresh_value_assigned_before_the_second_use_clears_the_move() {
    let body = "@tier(low)\nfn run() void {\n    let mut q = make()\n    eat(q)\n    q = make()\n    eat(q)\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn two_uniques_are_tracked_separately() {
    let body = "@tier(low)\nfn run(p: Unique<P>, q: Unique<P>) void {\n    eat(p)\n    eat(q)\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn the_diagnostic_keeps_the_unique_hint() {
    let body = "@tier(low)\nfn twice(p: Unique<P>) void {\n    eat(p)\n    eat(p)\n}\n";
    let report = check_source(&format!("{}{MAIN}", with_p(body)));
    let d = &report.diagnostics[0];
    assert_eq!(d.code, "MOVE-001");
    assert_eq!(d.message, "use of `p` after it was already moved");
    let hint = d.suggestion.as_deref().expect("a hint");
    assert!(hint.contains("Unique<T>"), "the `Unique` hint: {hint}");
    assert!(!hint.contains("@copy"), "and not the struct hint: {hint}");
}

// -- What is not a move -------------------------------------------------------------------------------------------------

#[test]
fn reading_fields_of_a_unique_local_never_moves_it() {
    // Separate statements: a move only counts against a later statement. This used to be rejected (a field read counted as a move).
    let body = "@tier(low)\nfn run() int {\n    let p = Unique.new(P { x = 1, y = 2 })\n    let a = p.x\n    let b = p.y\n    let c = p.x\n    return a + b + c\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn reading_fields_of_a_unique_parameter_never_moves_it() {
    let body = "@tier(low)\nfn run(p: Unique<P>) int {\n    let a = p.x\n    let b = p.y\n    let c = p.x\n    return a + b + c\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_field_write_never_moves_a_unique() {
    let body = "@tier(low)\nfn run(p: Unique<P>) int {\n    p.x = 5\n    p.y += 1\n    return p.x + p.y\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn indexing_a_unique_list_parameter_never_moves_it() {
    let body = "@tier(low)\nfn run(xs: Unique<List<int>>) int {\n    let a = xs[0]\n    let b = xs[1]\n    let c = xs[0]\n    return a + b + c\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn the_index_expression_is_still_looked_at() {
    // `xs[eaten]`: the index is walked, so moving the key twice is still caught.
    let body = "@tier(low)\nfn key(p: Unique<P>) int {\n    return 0\n}\n\n@tier(low)\nfn run(xs: Unique<List<int>>, p: Unique<P>) int {\n    let a = xs[key(p)]\n    let b = xs[key(p)]\n    return a + b\n}\n";
    assert!(codes(&with_p(body)).contains(&"MOVE-001"), "the index expression moves `p` twice");
}

#[test]
fn borrowing_is_not_moving() {
    let body = "@tier(low)\nfn run(p: Unique<P>) int {\n    let r = &p\n    let s = &p\n    return r.x + s.y\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn printing_a_unique_borrows_it() {
    let body = "@tier(low)\nfn run(n: Unique<int>) int {\n    println(n)\n    println(n)\n    return 0\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_builtin_method_call_never_moves_a_unique() {
    let body = "@tier(low)\nfn run(xs: Unique<List<int>>) int {\n    let a = xs.len()\n    let b = xs.len()\n    let c = xs.len()\n    return a + b + c\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_reference_parameter_is_never_tracked() {
    let body = "@tier(low)\nfn look(p: &Unique<P>) int {\n    let a = p\n    let b = p\n    return a.x + b.y\n}\n\n@tier(low)\nfn poke(p: &mut Unique<P>) int {\n    let a = p\n    let b = p\n    return 0\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_shared_parameter_is_not_tracked() {
    // `Shared<T>` clones instead of moving (the type table says so), so it is not a move-only value.
    let body = "@tier(low)\nfn run(s: Shared<P>) int {\n    let a = s\n    let b = s\n    return 0\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_name_that_also_names_something_else_in_the_function_is_left_alone() {
    // `p` is a `Unique` parameter and an int after the `let`: tracking by name would flag the ints.
    let body = "@tier(low)\nfn run(p: Unique<P>) int {\n    eat(p)\n    let p = 5\n    let a = p\n    let b = p\n    return a + b\n}\n";
    assert_eq!(codes(&with_p(body)), NONE);
}

#[test]
fn a_name_reused_for_a_struct_is_judged_by_the_type_it_has_then() {
    let body = "@tier(low)\nfn run(p: Unique<P>) int {\n    eat(p)\n    let p = P { x = 1, y = 2 }\n    let a = p\n    let b = p\n    return 0\n}\n";
    assert_eq!(codes(&with_p(body)), vec!["MOVE-001"]);
}

#[test]
fn unique_tracking_of_lets_is_unchanged() {
    let body = "@tier(low)\nfn run() int {\n    let a = Unique.new(5)\n    let b = a\n    let c = a\n    return 0\n}\n";
    assert_eq!(codes(body), vec!["MOVE-001"]);
}

#[test]
fn a_function_that_is_not_low_is_not_checked() {
    let body = "fn run() void {\n    let q = make()\n    eat(q)\n    eat(q)\n}\n";
    assert!(!codes(&with_p(body)).contains(&"MOVE-001"), "only LOW functions are move-checked");
}
