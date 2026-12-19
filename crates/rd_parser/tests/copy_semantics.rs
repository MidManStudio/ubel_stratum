//! `@copy` structs in the interpreter (D32.2, slice S2c; provisional, docs/LOW_DESIGN.md). A struct is shared everywhere
//! in the interpreter, so `let b = a` makes `b` an alias. A `@copy` struct is copied instead where the LOW rules apply:
//! passed into a LOW function (from HIGH or MID too), given back by one, and bound or assigned inside one. HIGH and MID
//! code keeps sharing, a struct that is not `@copy` is never copied, and a nested `@copy` struct is copied with it.
//! The native build does the same (S2d); `63_low_struct` and `64_low_copy` check the two agree at both widths.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn run(source: &str) -> String {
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
    result.unwrap_or_else(|e| panic!("run failed: {e}\n{source}"));
    output
}

const COPY_V: &str = "@copy\nstruct V {\n    x: int\n    y: int\n}\n\n";
const PLAIN_V: &str = "struct V {\n    x: int\n    y: int\n}\n\n";

fn with(structs: &str, body: &str) -> String {
    format!("{structs}{body}")
}

#[test]
fn a_copy_struct_passed_into_a_low_function_is_copied() {
    let src = with(COPY_V, "@tier(low)\nfn bump(v: V) int {\n    v.x += 1\n    return v.x\n}\n\nfn main() void {\n    let a = V { x = 1, y = 2 }\n    println(bump(a))\n    println(a.x)\n}\n");
    assert_eq!(run(&src), "2\n1\n");
}

#[test]
fn a_low_function_calling_a_low_function_copies_too() {
    let src = with(COPY_V, "@tier(low) {\n    fn bump(v: V) int {\n        v.x += 1\n        return v.x\n    }\n\n    fn twice(v: V) int {\n        let a = bump(v)\n        let b = bump(v)\n        return a * 100 + b\n    }\n}\n\nfn main() void {\n    println(twice(V { x = 1, y = 2 }))\n}\n");
    assert_eq!(run(&src), "202\n");
}

#[test]
fn binding_a_copy_struct_in_a_low_function_copies_it() {
    let src = with(COPY_V, "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    let b = a\n    b.x = 9\n    return a.x * 10 + b.x\n}\n\nfn main() void {\n    println(run())\n}\n");
    assert_eq!(run(&src), "19\n");
}

#[test]
fn assigning_a_copy_struct_in_a_low_function_copies_it() {
    let src = with(COPY_V, "@tier(low)\nfn run() int {\n    let q = V { x = 5, y = 6 }\n    let mut p = V { x = 1, y = 1 }\n    p = q\n    q.x = 50\n    return p.x * 100 + q.x\n}\n\nfn main() void {\n    println(run())\n}\n");
    assert_eq!(run(&src), "550\n");
}

#[test]
fn a_low_function_gives_a_copy_back() {
    let src = with(COPY_V, "@tier(low)\nfn same(v: V) V {\n    return v\n}\n\nfn main() void {\n    let a = V { x = 3, y = 4 }\n    let c = same(a)\n    c.x = 30\n    println(a.x)\n    println(c.x)\n}\n");
    assert_eq!(run(&src), "3\n30\n");
}

#[test]
fn high_and_mid_code_still_shares_a_copy_struct() {
    let high = with(COPY_V, "fn main() void {\n    let a = V { x = 1, y = 2 }\n    let h = a\n    h.x = 40\n    println(a.x)\n}\n");
    assert_eq!(run(&high), "40\n");
}

#[test]
fn a_struct_that_is_not_copy_is_never_copied() {
    // `bump` writes the caller's own object, as before D32.2: the struct is aliased, not copied.
    let src = with(PLAIN_V, "@tier(low)\nfn bump(v: V) int {\n    v.x += 1\n    return v.x\n}\n\nfn main() void {\n    let a = V { x = 1, y = 2 }\n    println(bump(a))\n    println(a.x)\n}\n");
    assert_eq!(run(&src), "2\n2\n");
}

#[test]
fn a_nested_copy_struct_is_copied_with_its_parent() {
    let src = "@copy\nstruct P {\n    x: int\n}\n\n@copy\nstruct Seg {\n    a: P\n    b: P\n}\n\n@tier(low)\nfn poke(s: Seg) int {\n    s.a.x = 99\n    return s.a.x\n}\n\nfn main() void {\n    let s = Seg { a = P { x = 1 }, b = P { x = 2 } }\n    println(poke(s))\n    println(s.a.x)\n}\n";
    assert_eq!(run(src), "99\n1\n");
}

#[test]
fn a_short_declaration_in_a_low_function_copies_too() {
    let src = with(COPY_V, "@tier(low)\nfn run() int {\n    let a = V { x = 1, y = 2 }\n    b := a\n    b.x = 9\n    return a.x * 10 + b.x\n}\n\nfn main() void {\n    println(run())\n}\n");
    assert_eq!(run(&src), "19\n");
}

#[test]
fn another_attribute_does_not_make_a_struct_copy() {
    let src = "@doc(\"a vector\")\nstruct V {\n    x: int\n    y: int\n}\n\n@tier(low)\nfn bump(v: V) int {\n    v.x += 1\n    return v.x\n}\n\nfn main() void {\n    let a = V { x = 1, y = 2 }\n    println(bump(a))\n    println(a.x)\n}\n";
    assert_eq!(run(src), "2\n2\n");
}

#[test]
fn a_high_function_taking_a_copy_struct_shares_it() {
    let src = with(COPY_V, "fn bump(v: V) int {\n    v.x += 1\n    return v.x\n}\n\nfn main() void {\n    let a = V { x = 1, y = 2 }\n    println(bump(a))\n    println(a.x)\n}\n");
    assert_eq!(run(&src), "2\n2\n");
}

#[test]
fn a_copy_struct_read_out_of_another_struct_and_given_back_is_copied() {
    // The value `get` gives back lives on in `o`, so only copying it on the way out keeps `c` independent.
    let src = "@copy\nstruct V {\n    x: int\n    y: int\n}\n\nstruct Out {\n    i: V\n}\n\n@tier(low)\nfn get(o: Out) V {\n    return o.i\n}\n\nfn main() void {\n    let o = Out { i = V { x = 1, y = 2 } }\n    let c = get(o)\n    c.x = 50\n    println(o.i.x)\n    println(c.x)\n}\n";
    assert_eq!(run(src), "1\n50\n");
}

