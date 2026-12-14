//! The unsafe rule for extern functions (docs/FFI_DESIGN.md, decision D19, FFI step 2).
//!
//! A call of an `extern fn` that is not `safe` needs an unsafe context: an `unsafe { }` statement or an
//! `unsafe { }` expression. The expression form is its own AST node (`ExprKind::Unsafe`), so these tests also pin
//! that every pass treats it like a block, and that a plain block is not an unsafe context. The `.ubl` fixtures
//! show whole programs; these tests pin the edges (where the context starts and ends, what inherits it: a closure does, and a function item cannot be nested).

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::check_source;

const EXTERN: &str = "extern fn labs(x: i64) i64\nsafe extern fn cbrt(x: f64) f64\n\n";

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

/// A program with the two externs and a `main` holding `body`.
fn main_with(body: &str) -> String {
    format!("{}@tier(low) fn main() void {{\n{}\n}}\n", EXTERN, body)
}

// -- Where the rule applies ----------------------------------------------------------------------------------

#[test]
fn a_call_outside_unsafe_is_reported_once() {
    assert_eq!(codes(&main_with("    let a = labs(-3)\n    println(a)")), vec!["TIER-018"]);
}

#[test]
fn the_statement_form_is_an_unsafe_context() {
    assert!(codes(&main_with("    unsafe { println(labs(-1)) }")).is_empty());
}

#[test]
fn the_value_form_is_an_unsafe_context() {
    assert!(codes(&main_with("    let a = unsafe { labs(-2) }\n    println(a)")).is_empty());
}

#[test]
fn a_plain_block_is_not_an_unsafe_context() {
    // The parser used to turn `unsafe { }` in expression position into a plain block; this pins the difference.
    assert_eq!(codes(&main_with("    let a = { labs(-3) }\n    println(a)")), vec!["TIER-018"]);
}

#[test]
fn a_safe_extern_needs_no_unsafe() {
    assert!(codes(&main_with("    let a = cbrt(27.0 as f64)\n    println(a)")).is_empty());
}

#[test]
fn an_ordinary_function_needs_no_unsafe() {
    let src = "fn twice(x: i64) i64 {\n    return x + x\n}\n\nfn main() void {\n    println(twice(4))\n}\n";
    assert!(codes(src).is_empty());
}

#[test]
fn naming_without_calling_is_reported() {
    // A pipe stage is a call written without parentheses.
    assert_eq!(codes(&main_with("    let n = 3\n    let a = n |> labs\n    println(a)")), vec!["TIER-018"]);
}

// -- Where the context starts and ends -----------------------------------------------------------------------

#[test]
fn the_context_ends_with_its_block() {
    let body = "    unsafe { println(labs(-1)) }\n    println(labs(-2))";
    assert_eq!(codes(&main_with(body)), vec!["TIER-018"]);
}

#[test]
fn the_context_ends_with_its_block_in_expression_form() {
    let body = "    let a = unsafe { labs(-1) }\n    let b = labs(-2)\n    println(a + b)";
    assert_eq!(codes(&main_with(body)), vec!["TIER-018"]);
}

#[test]
fn leaving_an_inner_block_keeps_the_outer_context() {
    let body = "    unsafe {\n        unsafe { println(labs(-1)) }\n        println(labs(-2))\n    }";
    assert!(codes(&main_with(body)).is_empty());
}

#[test]
fn the_context_does_not_leak_into_the_next_function() {
    let src = format!(
        "{}@tier(low) fn first() void {{\n    unsafe {{ println(labs(-1)) }}\n}}\n\n@tier(low) fn second() void {{\n    println(labs(-2))\n}}\n\nfn main() void {{\n    first()\n    second()\n}}\n",
        EXTERN
    );
    assert_eq!(codes(&src), vec!["TIER-018"]);
}

#[test]
fn a_closure_written_inside_an_unsafe_block_inherits_the_context() {
    // Provisional (docs/FFI_DESIGN.md, D19): unsafe is lexical, as in Rust.
    assert!(codes(&main_with("    let f = unsafe { fn(x: i64) labs(x) }\n    println(1)")).is_empty());
}

#[test]
fn a_closure_written_outside_unsafe_is_not_exempt() {
    assert_eq!(codes(&main_with("    let f = fn(x: i64) labs(x)\n    println(f(-1))")), vec!["TIER-018"]);
}

// -- ExprKind::Unsafe is walked like a block by every pass ---------------------------------------------------

/// The diagnostics of `template` with `KW ` removed (a plain block) and with `KW ` replaced by `unsafe `.
fn plain_and_unsafe(template: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    (codes(&template.replace("KW ", "")), codes(&template.replace("KW ", "unsafe ")))
}

#[test]
fn name_resolution_walks_into_an_unsafe_expression() {
    let (plain, with_unsafe) = plain_and_unsafe("fn main() void {\n    let a = KW { nope }\n    println(a)\n}\n");
    assert!(!plain.is_empty(), "the plain block reports the unknown name");
    assert_eq!(plain, with_unsafe);
}

#[test]
fn type_inference_walks_into_an_unsafe_expression() {
    let (plain, with_unsafe) = plain_and_unsafe("fn main() void {\n    let a: bool = KW { 1 }\n    println(a)\n}\n");
    assert!(!plain.is_empty(), "the plain block reports the mismatch");
    assert_eq!(plain, with_unsafe);
}

#[test]
fn the_tier_check_walks_into_an_unsafe_expression() {
    let tpl = "fn helper() int {\n    return 1\n}\n\n@tier(low)\nfn f() int {\n    return KW { helper() }\n}\n\nfn main() void {\n    println(f())\n}\n";
    let (plain, with_unsafe) = plain_and_unsafe(tpl);
    assert_eq!(plain, vec!["TIER-005"]);
    assert_eq!(plain, with_unsafe);
}

#[test]
fn move_checking_treats_an_unsafe_expression_as_a_block() {
    let tpl = "@tier(low)\nfn main() void {\n    let a = Unique.new(42)\n    let b = a\n    let c = KW { a }\n}\n";
    let (plain, with_unsafe) = plain_and_unsafe(tpl);
    assert_eq!(plain, with_unsafe, "plain {:?}, unsafe {:?}", plain, with_unsafe);
}

#[test]
fn arena_borrow_checking_treats_an_unsafe_expression_as_a_block() {
    let tpl = "struct Vec2 {\n    x: int\n    y: int\n}\n\n@tier(mid)\nfn bigger [lifetime L] (a: &L Vec2, b: &L Vec2) int {\n    return a.x + b.x\n}\n\n@tier(mid)\nfn run(g: Vec2) int {\n    with arena(256) {\n        let v = Vec2 { x = 3, y = 4 }\n        return KW { bigger(&v, &g) }\n    }\n}\n\nfn main() void {\n    let g = Vec2 { x = 1, y = 2 }\n    println(run(g))\n}\n";
    let (plain, with_unsafe) = plain_and_unsafe(tpl);
    assert_eq!(plain, with_unsafe, "plain {:?}, unsafe {:?}", plain, with_unsafe);
}

#[test]
fn borrow_facts_treat_an_unsafe_expression_as_a_block() {
    // A read of `n` while `p` holds a `&mut` is not seen inside a block-valued expression (the control-flow
    // graph keeps it as one opaque unit, which is also true of a plain block). `unsafe { }` must behave the same.
    let tpl = "@tier(low)\nfn f() int {\n    let mut n = 10\n    let p = &mut n\n    let y = KW { n }\n    return *p + y\n}\n\nfn main() void {\n    println(f())\n}\n";
    let (plain, with_unsafe) = plain_and_unsafe(tpl);
    assert_eq!(plain, with_unsafe, "plain {:?}, unsafe {:?}", plain, with_unsafe);
}

#[test]
fn outlives_checking_treats_an_unsafe_expression_as_a_block() {
    let tpl = "@tier(low)\nfn take [lifetime L] (v: &L int) &L int {\n    return v\n}\n\n@tier(low)\nfn call_after_kill() int {\n    let mut n = 42\n    let p = &n\n    n = 7\n    let result = KW { take(p) }\n    return *result\n}\n\nfn main() void {\n    println(call_after_kill())\n}\n";
    let (plain, with_unsafe) = plain_and_unsafe(tpl);
    assert_eq!(plain, with_unsafe, "plain {:?}, unsafe {:?}", plain, with_unsafe);
}

#[test]
fn the_task_origin_walk_sees_through_an_unsafe_expression() {
    // `t` is bound to a block whose tail is an async call; the walk finds that call, so spawning `t` is fine.
    let tpl = "async fn work(n: int) Task<int> {\n    return n * 2\n}\n\nfn go() void {\n    let t = KW { work(1) }\n    Task.spawn(t)\n}\n\nfn main() void {\n}\n";
    let (plain, with_unsafe) = plain_and_unsafe(tpl);
    assert!(plain.is_empty(), "the plain block is accepted: {:?}", plain);
    assert_eq!(plain, with_unsafe);
}

#[test]
fn the_interpreter_evaluates_an_unsafe_expression_as_a_block() {
    let src = "fn main() void {\n    let a = unsafe { 1 + 2 }\n    println(a)\n}\n";
    let tokens = ubel_stratum::lexer::tokenize(src).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, src.to_string())
        .unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, src.to_string())
        .unwrap_or_else(|_| panic!("source should pass sema"));

    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(ctx.int_literal_types);
    let result = interp.run_program(&program);
    let output = ubel_stratum::builtins::global::io::take_captured_output();

    result.expect("the program runs");
    assert_eq!(output.trim(), "3");
}
