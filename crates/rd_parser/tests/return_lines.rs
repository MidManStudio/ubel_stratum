//! `return`, `or return` and `break` take a value only from their own line, since a new line ends the statement; and
//! the value after `or return` is checked like any returned value.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn run(source: &str) -> String {
    let report = check_source(source);
    assert!(matches!(report.stage, Stage::Clean), "program should check clean: {:?}\n{source}", report.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>());
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string()).unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, source.to_string()).unwrap_or_else(|_| panic!("source should pass sema"));
    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(ctx.int_literal_types);
    interp.set_trait_call_sites(ctx.trait_call_sites);
    let result = interp.run_program(&program);
    let output = ubel_stratum::builtins::global::io::take_captured_output();
    result.unwrap_or_else(|e| panic!("run failed: {e}\n{source}"));
    output
}

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

/// A function `f` with this signature tail and body, and a `main` that does nothing.
fn only(signature: &str, body: &str) -> String {
    format!("fn f(v: int?) {signature} {{\n{body}\n}}\n\nfn main() void {{}}\n")
}

#[test]
fn the_line_after_a_bare_or_return_is_its_own_statement() {
    let source = "fn log(v: int?) void {\n    let a = v or return\n    println(\"got\", a)\n}\n\nfn main() void {\n    log(7)\n    log(null)\n    println(\"done\")\n}\n";
    assert_eq!(run(source), "got 7\ndone\n");
}

#[test]
fn the_line_after_a_bare_return_is_not_its_value() {
    let source = "fn noisy() void {\n    println(\"never\")\n}\n\nfn f() void {\n    return // nothing to give back\n    noisy()\n}\n\nfn main() void {\n    f()\n    println(\"done\")\n}\n";
    assert_eq!(run(source), "done\n");
}

#[test]
fn the_line_after_a_bare_break_is_not_its_value() {
    let source = "fn noisy() void {\n    println(\"never\")\n}\n\nfn main() void {\n    while true {\n        break\n        noisy()\n    }\n    println(\"done\")\n}\n";
    assert_eq!(run(source), "done\n");
}

#[test]
fn a_value_on_the_same_line_is_returned_even_if_it_goes_on_for_several() {
    let source = "fn pick(v: int?) int {\n    let a = v or return match 1 {\n        1 => 10,\n        _ => 20,\n    }\n    return (\n        a + 1\n    )\n}\n\nfn main() void {\n    println(pick(null), pick(4))\n}\n";
    assert_eq!(run(source), "10 5\n");
}

#[test]
fn a_semicolon_still_ends_it() {
    let source = "fn log(v: int?) void {\n    let a = v or return; println(\"got\", a)\n}\n\nfn main() void {\n    log(7)\n}\n";
    assert_eq!(run(source), "got 7\n");
}

#[test]
fn a_function_with_a_result_needs_it_on_the_same_line() {
    assert_eq!(codes(&only("int", "    return\n        5")), vec!["TYPE-101"]);
    assert_eq!(codes(&only("int", "    let a = v or return\n        0\n    return a")), vec!["TYPE-101"]);
    assert_eq!(codes(&only("int", "    let a = v or return 0\n    return a")), Vec::<&str>::new());
}

#[test]
fn the_value_after_or_return_is_checked_like_any_returned_value() {
    assert_eq!(codes(&only("void", "    let a = v or return nowhere")), vec!["NAME-001"]);
    assert_eq!(codes(&only("int", "    let a = v or return a\n    return a")), vec!["NAME-001"]);
    assert_eq!(codes(&only("int", "    let a = v or return \"no\"\n    return a")), vec!["TYPE-101"]);
    assert_eq!(codes(&only("void", "    let a = v or return 5")), vec!["TYPE-101"]);
}

#[test]
fn the_tier_rules_reach_the_value_after_or_return() {
    let source = "fn make() int {\n    return 1\n}\n\n@tier(low)\nfn f(v: int?) int {\n    let a = v or return make()\n    return a\n}\n\nfn main() void {}\n";
    assert_eq!(codes(source), vec!["TIER-005"]);
}
