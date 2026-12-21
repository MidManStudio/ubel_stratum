//! `*p`, `p.get()`, `p.take()` and `p.set(v)` on a `Unique<T>` (D32.5, slice S3b1; provisional, docs/LOW_DESIGN.md).
//! Sema types them (`*p` and `get` and `take` give the `T`, `set` takes a `T` and gives nothing), the interpreter runs
//! them, and the move checker knows that `take` moves the owner while `*p`, `get` and `set` only use it. A method the
//! owned struct declares with the same name wins. `*p = v` as a statement is written `deref p = v`: a line that starts
//! with `*` would continue the line above as a product. The native build of all this is S3b2.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn run_result(source: &str) -> Result<String, String> {
    let report = check_source(source);
    assert!(matches!(report.stage, Stage::Clean), "program should check clean: {:?}", report.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>());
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
    result.map(|_| output).map_err(|e| e.to_string())
}

fn run(source: &str) -> String {
    run_result(source).unwrap_or_else(|e| panic!("run failed: {e}\n{source}"))
}

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

const P: &str = "struct P {\n    x: int\n    y: int\n}\n\n";
const EAT: &str = "@tier(low)\nfn eat(p: Unique<P>) void {\n}\n\n";
const MAIN: &str = "\nfn main() void {\n    println(1)\n}\n";
const NONE: Vec<&str> = Vec::new();

/// A LOW function `run() int` with the given body, and a `main` that prints what it gives back.
fn prog(body: &str) -> String {
    format!("{P}@tier(low)\nfn run() int {{\n{body}\n}}\n\nfn main() void {{\n    println(run())\n}}\n")
}

/// A LOW function `f() void` with the given body, next to `P`, `eat` and a `main`.
fn moves(body: &str) -> String {
    format!("{P}{EAT}@tier(low)\nfn f() void {{\n{body}\n}}\n{MAIN}")
}

// -- The interpreter runs them -----------------------------------------------------------------------------------------

#[test]
fn deref_gives_the_value_a_unique_owns() {
    assert_eq!(run(&prog("    let p = Unique.new(5)\n    return *p")), "5\n");
}

#[test]
fn get_gives_the_value_a_unique_owns() {
    assert_eq!(run(&prog("    let p = Unique.new(5)\n    return p.get() + 1")), "6\n");
}

#[test]
fn deref_assignment_replaces_the_value() {
    assert_eq!(run(&prog("    let p = Unique.new(1)\n    deref p = 7\n    return *p")), "7\n");
}

#[test]
fn a_compound_deref_assignment_updates_the_value() {
    assert_eq!(run(&prog("    let p = Unique.new(1)\n    deref p += 4\n    return *p")), "5\n");
}

#[test]
fn set_replaces_the_value() {
    assert_eq!(run(&prog("    let p = Unique.new(1)\n    p.set(9)\n    return p.get()")), "9\n");
}

#[test]
fn set_replaces_a_struct_and_its_fields_are_read_through_the_unique() {
    let body = "    let p = Unique.new(P { x = 1, y = 2 })\n    p.set(P { x = 7, y = 8 })\n    return p.x * 10 + p.y";
    assert_eq!(run(&prog(body)), "78\n");
}

#[test]
fn take_gives_the_struct_out() {
    let body = "    let p = Unique.new(P { x = 3, y = 4 })\n    let q = p.take()\n    return q.x * 10 + q.y";
    assert_eq!(run(&prog(body)), "34\n");
}

#[test]
fn set_in_a_loop_keeps_replacing_the_value() {
    let body = "    let p = Unique.new(0)\n    let mut i = 0\n    while i < 3 {\n        p.set(p.get() + 1)\n        i += 1\n    }\n    return *p";
    assert_eq!(run(&prog(body)), "3\n");
}

#[test]
fn a_method_of_the_owned_struct_named_get_is_called_instead() {
    let src = format!("{P}@tier(low)\nextend P {{\n    fn get(self) int {{\n        return self.x + 100\n    }}\n}}\n\n@tier(low)\nfn run() int {{\n    let p = Unique.new(P {{ x = 1, y = 2 }})\n    return p.get()\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    assert_eq!(run(&src), "101\n");
}

#[test]
fn a_unique_that_holds_a_list_keeps_the_lists_own_get_and_set() {
    let src = "@tier(low)\nfn run() int {\n    let p = Unique.new([10, 20, 30])\n    p.set(1, 99)\n    let v: int = p.get(1)\n    return v + p.len()\n}\n\nfn main() void {\n    println(run())\n}\n";
    assert_eq!(run(src), "102\n");
}

#[test]
fn a_method_of_the_owned_struct_wins_when_the_owned_type_comes_from_a_generic() {
    let src = format!("{P}@tier(low)\nextend P {{\n    fn get(self) int {{\n        return self.x + 100\n    }}\n}}\n\n@tier(low)\nfn wrap<T>(v: T) Unique<T> {{\n    return Unique.new(v)\n}}\n\n@tier(low)\nfn run() int {{\n    let p = wrap(P {{ x = 1, y = 2 }})\n    return p.get()\n}}\n\nfn main() void {{\n    println(run())\n}}\n");
    assert_eq!(run(&src), "101\n");
}

#[test]
fn set_on_a_unique_that_is_not_in_a_local_variable_stops_the_run() {
    let src = "struct H {\n    u: Unique<int>\n}\n\n@tier(low)\nfn run() int {\n    let h = H { u = Unique.new(1) }\n    h.u.set(2)\n    return h.u.get()\n}\n\nfn main() void {\n    println(run())\n}\n";
    let err = run_result(src).expect_err("set through a field is not supported yet");
    assert!(err.contains("local variable"), "{err}");
}

#[test]
fn deref_assignment_through_a_field_stops_the_run() {
    let src = "struct H {\n    u: Unique<int>\n}\n\n@tier(low)\nfn run() int {\n    let h = H { u = Unique.new(1) }\n    deref h.u = 2\n    return 0\n}\n\nfn main() void {\n    println(run())\n}\n";
    let err = run_result(src).expect_err("deref assignment through a field is not supported yet");
    assert!(err.contains("local variable"), "{err}");
}

// -- Sema types them ---------------------------------------------------------------------------------------------------

#[test]
fn deref_of_a_plain_int_is_still_refused() {
    assert_eq!(codes(&prog("    let q = 5\n    return *q")), vec!["TYPE-114"]);
}

#[test]
fn deref_of_a_unique_has_the_type_it_owns() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    let b: bool = *p\n    return 0")), vec!["TYPE-101"]);
}

#[test]
fn get_has_the_type_the_unique_owns() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    let b: bool = p.get()\n    return 0")), vec!["TYPE-101"]);
}

#[test]
fn take_has_the_type_the_unique_owns() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    let b: bool = p.take()\n    return 0")), vec!["TYPE-101"]);
}

#[test]
fn set_takes_the_type_the_unique_owns() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    p.set(\"x\")\n    return 0")), vec!["TYPE-101"]);
}

#[test]
fn set_gives_nothing_back() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    let n: int = p.set(2)\n    return n")), vec!["TYPE-101"]);
}

#[test]
fn get_and_take_take_no_arguments() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    return p.get(1)")), vec!["TYPE-102"]);
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    return p.take(1)")), vec!["TYPE-102"]);
}

#[test]
fn set_takes_exactly_one_argument() {
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    p.set()\n    return 0")), vec!["TYPE-102"]);
    assert_eq!(codes(&prog("    let p = Unique.new(1)\n    p.set(1, 2)\n    return 0")), vec!["TYPE-102"]);
}

#[test]
fn a_method_of_the_owned_struct_with_the_same_name_has_its_own_type() {
    let src = format!("{P}@tier(low)\nextend P {{\n    fn take(self) bool {{\n        return true\n    }}\n}}\n\n@tier(low)\nfn run() int {{\n    let p = Unique.new(P {{ x = 1, y = 2 }})\n    let b: bool = p.take()\n    return 0\n}}\n{MAIN}");
    assert_eq!(codes(&src), NONE);
}

// -- The move checker knows which of them moves the owner --------------------------------------------------------------

#[test]
fn deref_get_and_set_use_the_unique_without_moving_it() {
    let body = "    let p = Unique.new(1)\n    let a = *p\n    let b = *p\n    p.set(a + b)\n    let c = p.get()\n    let d = p.get()\n    println(c + d)";
    assert_eq!(codes(&moves(body)), NONE);
}

#[test]
fn deref_of_a_unique_parameter_does_not_move_it() {
    let src = format!("@tier(low)\nfn f(p: Unique<int>) int {{\n    return *p + *p\n}}\n{MAIN}");
    assert_eq!(codes(&src), NONE);
}

#[test]
fn take_moves_the_unique() {
    let body = "    let p = Unique.new(P { x = 1, y = 2 })\n    let a = p.take()\n    let b = p.take()";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn deref_after_take_is_a_use_after_move() {
    let body = "    let p = Unique.new(1)\n    let a = p.take()\n    let b = *p";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn get_after_take_is_a_use_after_move() {
    let body = "    let p = Unique.new(1)\n    let a = p.take()\n    let b = p.get()";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn set_after_take_is_a_use_after_move() {
    let body = "    let p = Unique.new(1)\n    let a = p.take()\n    p.set(2)";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn deref_after_passing_the_unique_on_is_a_use_after_move() {
    let body = "    let p = Unique.new(P { x = 1, y = 2 })\n    eat(p)\n    let q = *p";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn get_after_moving_the_unique_into_another_binding_is_a_use_after_move() {
    let body = "    let p = Unique.new(1)\n    let q = p\n    let a = p.get()";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn a_unique_taken_on_one_branch_cannot_be_read_after_it() {
    let body = "    let p = Unique.new(1)\n    if true {\n        let a = p.take()\n    }\n    let b = p.get()";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn set_moves_the_value_it_is_given() {
    let body = "    let p = Unique.new(P { x = 1, y = 2 })\n    let q = P { x = 3, y = 4 }\n    p.set(q)\n    let n = q.x";
    assert_eq!(codes(&moves(body)), vec!["MOVE-001"]);
}

#[test]
fn a_struct_method_named_get_called_after_the_struct_moved_is_a_use_after_move() {
    let src = format!("{P}@tier(low)\nextend P {{\n    fn get(self) int {{\n        return self.x\n    }}\n}}\n\n@tier(low)\nfn f() void {{\n    let a = P {{ x = 1, y = 2 }}\n    let b = a\n    let c = a.get()\n}}\n{MAIN}");
    assert_eq!(codes(&src), vec!["MOVE-001"]);
}
