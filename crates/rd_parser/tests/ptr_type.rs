//! `Ptr<T>`, a raw C pointer (docs/FFI_DESIGN.md, FFI slice 2): a compiler builtin like `Unique<T>`, so that it is a type of
//! its own. Before it existed `Ptr<u8>` was an unresolved name, which sema turns into `Unknown`, a type that unifies with
//! anything: a `5` was accepted where a `Ptr<u8>` was wanted. These tests pin what sema now says about it: what it is
//! made from (`List<T>.as_ptr()`, a cast), what it is compared with, how many type arguments it takes, that a generic
//! function sees through it, and that the interpreter, which has no pointers, says so plainly.
//! The native backend lowers it in the next step; here nothing is built.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::builtins::instance::{is_builtin_instance_method_name, method_names, ReceiverKind};
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::check_source;

fn codes(source: &str) -> Vec<&'static str> {
    // Without TIER-020: these tests are about the pointer's type, and most of their programs keep their pointers in a
    // HIGH `main`, which the tier rule refuses (D31; the rule is pinned in tests/low_only.rs).
    check_source(source).diagnostics.iter().map(|d| d.code).filter(|c| *c != "TIER-020").collect()
}

fn messages(source: &str) -> Vec<String> {
    check_source(source).diagnostics.iter().filter(|d| d.code != "TIER-020").map(|d| d.message.clone()).collect()
}

fn is_clean(source: &str) -> bool {
    codes(source).is_empty()
}

/// A `main` that makes a list of `u32` and a list of `u8`, and takes a pointer to each.
fn with_lists(body: &str) -> String {
    format!(
        "fn main() void {{\n    let xs: List<u32> = List.new()\n    xs.push(1)\n    let ys: List<u8> = List.new()\n    ys.push(1)\n    let p = xs.as_ptr()\n    let q = ys.as_ptr()\n{body}\n}}\n"
    )
}

#[test]
fn a_pointer_is_a_type_of_its_own_not_unknown() {
    let src = "fn f(p: Ptr<u8>) void {\n    println(1)\n}\n\nfn main() void {\n    f(5)\n}\n";
    assert_eq!(codes(src), ["TYPE-101"]);
    let msg = &messages(src)[0];
    assert!(msg.contains("`Ptr<u8>`") && msg.contains("`int`"), "{msg}");
}

#[test]
fn as_ptr_gives_a_pointer_to_the_element_type() {
    assert!(is_clean(&with_lists("    let r: Ptr<u32> = p\n    let s: Ptr<u8> = q\n    println(1)")));
    // The wrong pointee is a mismatch, reported on the element types.
    let src = with_lists("    let r: Ptr<u8> = p\n    println(1)");
    assert_eq!(codes(&src), ["TYPE-101"]);
    let msg = &messages(&src)[0];
    assert!(msg.contains("`u8`") && msg.contains("`u32`"), "{msg}");
}

#[test]
fn two_pointers_of_the_same_type_unify_and_compare_and_a_cast_makes_or_reads_one() {
    // `unify` has an arm for `Ptr`: without it two `Ptr<u32>` were reported as a mismatch of `Ptr<u32>` with `Ptr<u32>`.
    let src = with_lists(
        "    let r: Ptr<u32> = p\n    let n = p as usize\n    let back = n as Ptr<u32>\n    let nul = 0 as Ptr<u8>\n    println(back == r)\n    println(back != p)\n    println(nul.is_null())\n    println(q.is_null())",
    );
    assert!(is_clean(&src), "{:?}", messages(&src));
}

#[test]
fn pointers_to_different_types_do_not_compare() {
    let src = with_lists("    println(p == q)");
    assert_eq!(codes(&src), ["TYPE-101"]);
}

#[test]
fn a_pointer_takes_exactly_one_type_argument() {
    let src = "fn f(a: Ptr<u8, u8>, b: Ptr) void {\n    println(1)\n}\n\nfn main() void {\n    println(2)\n}\n";
    assert_eq!(codes(src), ["TYPE-108", "TYPE-108"]);
    let msgs = messages(src);
    assert!(msgs[0].contains("`Ptr` expects 1 type argument(s), found 2"), "{msgs:?}");
    assert!(msgs[1].contains("`Ptr` expects 1 type argument(s), found 0"), "{msgs:?}");
}

#[test]
fn a_pointer_has_is_null_and_no_other_method() {
    assert!(is_clean(&with_lists("    println(p.is_null())")));
    // It gives a `bool`, and takes no argument.
    assert!(is_clean(&with_lists("    let b: bool = p.is_null()\n    println(b)")));
    assert_eq!(codes(&with_lists("    let n: int = p.is_null()\n    println(n)")), ["TYPE-101"]);
    assert!(!is_clean(&with_lists("    println(p.is_null(1))")));
    let src = with_lists("    p.frob()");
    assert_eq!(codes(&src), ["TYPE-104"]);
    assert!(messages(&src)[0].contains("`Ptr<u32>` has no method `frob`"), "{:?}", messages(&src));
}

#[test]
fn only_a_list_gives_a_pointer_with_as_ptr() {
    let src = "fn main() void {\n    let s = \"abc\"\n    let p = s.as_ptr()\n    println(1)\n}\n";
    assert_eq!(codes(src), ["TYPE-104"]);
}

#[test]
fn a_pointer_goes_in_a_field_a_list_a_parameter_and_a_result() {
    let src = "struct S {\n    p: Ptr<u8>\n    n: int\n}\n\n\
               fn pick(a: Ptr<u8>, b: Ptr<u8>, first: bool) Ptr<u8> {\n    if first {\n        return a\n    }\n    return b\n}\n\n\
               fn main() void {\n    let ys: List<u8> = List.new()\n    ys.push(1)\n    let s = S { p = ys.as_ptr(), n = 1 }\n\
               \x20   let ps: List<Ptr<u8>> = List.new()\n    ps.push(pick(s.p, 0 as Ptr<u8>, true))\n    ps.push(0 as Ptr<u8>)\n    println(ps.len())\n}\n";
    assert!(is_clean(src), "{:?}", messages(src));
}

#[test]
fn a_generic_function_sees_the_pointee_through_a_pointer() {
    // `substitute` has an arm for `Ptr`: the `T` of `Ptr<T>` is the pointee of the argument.
    let ok = "fn same<T>(p: Ptr<T>) Ptr<T> {\n    return p\n}\n\nfn main() void {\n    let ys: List<u8> = List.new()\n    ys.push(1)\n    let q: Ptr<u8> = same(ys.as_ptr())\n    println(q.is_null())\n}\n";
    assert!(is_clean(ok), "{:?}", messages(ok));
    let bad = ok.replace("let q: Ptr<u8>", "let q: Ptr<u32>");
    assert_eq!(codes(&bad), ["TYPE-101"]);
}

#[test]
fn the_element_type_may_be_found_out_after_the_pointer_is_made() {
    // `zonk` has an arm for `Ptr`: the pointee is an inference variable when `as_ptr` is called.
    let src = "fn main() void {\n    let xs = List.new()\n    let p = xs.as_ptr()\n    xs.push(5 as u8)\n    let q: Ptr<u32> = p\n    println(1)\n}\n";
    assert_eq!(codes(src), ["TYPE-101"]);
    let ok = src.replace("Ptr<u32>", "Ptr<u8>");
    assert!(is_clean(&ok), "{:?}", messages(&ok));
}

#[test]
fn ptr_is_a_reserved_name_like_unique() {
    // A user type of that name is shadowed by the builtin, as `Unique` is.
    let src = "struct Ptr {\n    x: int\n}\n\nfn f(p: Ptr) void {\n    println(1)\n}\n\nfn main() void {\n    println(2)\n}\n";
    assert_eq!(codes(src), ["TYPE-108"]);
}

/// Run a program that passes `check_source` in the interpreter; the text of the error it ends with.
fn run_error(source: &str) -> String {
    assert!(is_clean(source), "program should check clean: {:?}", messages(source));
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string()).unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, source.to_string()).unwrap_or_else(|_| panic!("source should pass sema"));
    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(ctx.int_literal_types);
    interp.set_trait_call_sites(ctx.trait_call_sites);
    let result = interp.run_program(&program).map(|_| ());
    let _ = ubel_stratum::builtins::global::io::take_captured_output();
    result.expect_err("the interpreter has no pointers")
}

#[test]
fn the_interpreter_says_a_pointer_exists_only_in_a_native_build() {
    // A pointer exists only in LOW (D31), and a program that goes on to run has to pass the tier check.
    let src = r#"@tier(low)
fn show(xs: List<u8>) void {
    println(xs.as_ptr().is_null())
}

fn main() void {
    let xs: List<u8> = List.new()
    xs.push(1)
    show(xs)
}
"#;
    let msg = run_error(src);
    assert!(msg.contains("as_ptr gives a raw pointer, which exists only in a native build"), "{msg}");
}

#[test]
fn the_method_names_are_registered_so_move_analysis_knows_they_never_consume_their_receiver() {
    assert!(method_names(ReceiverKind::List).contains(&"as_ptr"));
    assert!(method_names(ReceiverKind::Ptr).contains(&"is_null"));
    assert!(is_builtin_instance_method_name("as_ptr"));
    assert!(is_builtin_instance_method_name("is_null"));
}

/// The type sema records for each expression that is a pointer, as text.
fn recorded_pointer_types(source: &str) -> Vec<String> {
    assert!(is_clean(source), "program should check clean: {:?}", messages(source));
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string()).unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, source.to_string()).unwrap_or_else(|_| panic!("source should pass sema"));
    ctx.expr_types
        .values()
        .map(|&id| ctx.types.get(id).display(&ctx.types, &ctx.symbols))
        .filter(|text| text.starts_with("Ptr<"))
        .collect()
}

#[test]
fn the_types_sema_records_name_the_pointee() {
    // `zonk` has an arm for `Ptr`: what the emitter reads must say `Ptr<u8>`, not a pointer to a type still unknown.
    let src = r#"@tier(low)
fn made(xs: List<u8>) void {
    let p = xs.as_ptr()
    let q: Ptr<u8> = p
    println(q.is_null())
}

fn main() void {
    let xs: List<u8> = List.new()
    xs.push(5 as u8)
    made(xs)
}
"#; // The element type is no longer found out late here: a pointer exists only in LOW (D31), where no list can be made.
    let recorded = recorded_pointer_types(src);
    assert!(!recorded.is_empty());
    assert!(recorded.iter().all(|t| t == "Ptr<u8>"), "{recorded:?}");
}

/// Lend a reference to a value that lives in an arena to `peek`, a function with the given signature rest, and use the result.
/// (docs/ARENA_BORROW_RULES.md: a callee may take such a reference only if what it gives back cannot hold one, rule R3.)
fn lend(signature_and_body: &str) -> String {
    format!(
        "struct Vec2 {{\n    x: int\n    y: int\n}}\n\n@tier(mid)\nfn peek{signature_and_body}\n\n@tier(mid)\nfn run() void {{\n    with arena(256) {{\n        let v = Vec2 {{ x = 3, y = 4 }}\n        let p = peek(&v)\n        println(p.is_null())\n    }}\n}}\n\nfn main() void {{\n    run()\n}}\n"
    )
}

#[test]
fn a_reference_to_an_arena_value_may_be_lent_to_a_function_that_gives_back_a_plain_pointer() {
    // A `Ptr<u8>` cannot hold a reference (`can_carry_ref`), so the result is no way for the borrow to leave the call.
    let src = lend("(a: &Vec2) Ptr<u8> {\n    return 0 as Ptr<u8>\n}");
    assert!(is_clean(&src), "{:?}", messages(&src));
}

#[test]
fn but_not_to_one_that_gives_back_a_pointer_to_a_reference() {
    // A `Ptr<&Vec2>` can: the pointer is only as harmless as what it points to, as a `List<&Vec2>` is.
    let src = lend("(a: &Vec2) Ptr<&Vec2> {\n    return 0 as Ptr<&Vec2>\n}");
    assert!(!is_clean(&src), "the borrow could leave the arena inside the result");
}

#[test]
fn a_pointer_to_a_lent_reference_is_no_place_to_keep_it() {
    // R4: no other parameter may be a place a lent reference could be stored into. A `Ptr<&A Vec2>` is one, as a list of
    // references is; a plain `Ptr<u8>` is not. (The lifetime count of rule R2 never gets a say: R3 and R4 reject first.)
    let one = lend("[lifetime A] (a: &A Vec2) Ptr<u8> {\n    return 0 as Ptr<u8>\n}");
    assert!(is_clean(&one), "{:?}", messages(&one));
    let plain_other = lend("(a: &Vec2, b: Ptr<u8>) Ptr<u8> {\n    return b\n}").replace("let p = peek(&v)", "let p = peek(&v, 0 as Ptr<u8>)");
    assert!(is_clean(&plain_other), "{:?}", messages(&plain_other));
    let two = lend("[lifetime A] (a: &A Vec2, b: Ptr<&A Vec2>) Ptr<u8> {\n    return 0 as Ptr<u8>\n}")
        .replace("let p = peek(&v)", "let p = peek(&v, 0 as Ptr<&Vec2>)");
    assert!(!is_clean(&two), "the other parameter could keep the lent reference");
}
