//! `c"text"`, a C string literal (docs/FFI_DESIGN.md, FFI slice 2b-1, decision D30; provisional): a static, NUL-terminated
//! `Ptr<u8>`, written like Rust's `c"..."`. These tests pin the front end: that `c"` starts one token holding the text
//! without its NUL (escapes, UTF-8 and several lines included), that `c` stays an ordinary name everywhere else, that
//! `return c"x"` is read as returning it, that its type is `Ptr<u8>` and nothing else, the three ways it can be written
//! wrongly (no closing quote, a NUL, an escape a plain string does not have), and that the interpreter, which has no
//! pointers, says so. The native backend's side (the constant, the width, the tiers) is in `ubel_llvm/tests/cstring_native.rs`.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum::lexer::{tokenize, TokenType};
use ubel_stratum_rd::{check_source, Stage};

fn codes(source: &str) -> Vec<&'static str> {
    // Without TIER-020: these tests are about the literal, and most of their programs keep it in a HIGH `main`, which
    // the tier rule refuses (D31; the rule is pinned in tests/low_only.rs).
    check_source(source).diagnostics.iter().map(|d| d.code).filter(|c| *c != "TIER-020").collect()
}

fn messages(source: &str) -> Vec<String> {
    check_source(source).diagnostics.iter().filter(|d| d.code != "TIER-020").map(|d| d.message.clone()).collect()
}

fn is_clean(source: &str) -> bool {
    codes(source).is_empty()
}

/// A program whose `main` is the given statements.
fn in_main(body: &str) -> String {
    format!("fn main() void {{\n{body}\n}}\n")
}

/// The text of the one C string token of `source`, and the tokens around it are checked by the caller.
fn only_c_string(source: &str) -> String {
    let tokens = tokenize(source).expect("source should lex");
    let found: Vec<&String> = tokens.iter().filter_map(|t| if let TokenType::CStringLit(s) = &t.kind { Some(s) } else { None }).collect();
    assert_eq!(found.len(), 1, "{tokens:?}");
    found[0].clone()
}

// -- The lexer ---------------------------------------------------------------------------------------------------------

#[test]
fn a_c_string_is_one_token_holding_the_text_without_a_nul() {
    let tokens = tokenize("c\"hi\"").expect("lexes");
    assert_eq!(tokens.len(), 2, "the literal and the end of input: {tokens:?}");
    assert_eq!(tokens[0].kind, TokenType::CStringLit("hi".to_string()));
    assert_eq!(tokens[0].lexeme, "c\"hi\"");
    assert_eq!((tokens[0].span.start, tokens[0].span.end), (0, 5));
    // The empty literal is a pointer to one NUL byte: the text is empty.
    assert_eq!(only_c_string("c\"\""), "");
}

#[test]
fn the_escapes_are_those_of_a_plain_string() {
    assert_eq!(only_c_string("c\"a\\tb\\n\\\"q\\\" \\\\ \\r\""), "a\tb\n\"q\" \\ \r");
}

#[test]
fn text_that_is_not_ascii_is_kept_and_a_literal_may_span_lines() {
    assert_eq!(only_c_string("c\"h\u{e9}llo \u{1f980}\""), "h\u{e9}llo \u{1f980}");
    let tokens = tokenize("c\"a\nb\" x").expect("lexes");
    assert_eq!(tokens[0].kind, TokenType::CStringLit("a\nb".to_string()));
    let x = &tokens[1];
    assert_eq!(x.kind, TokenType::Ident("x".to_string()));
    assert_eq!(x.span.line, 2, "the line count goes on through the literal: {x:?}");
}

#[test]
fn a_c_that_is_a_name_is_still_a_name() {
    let tokens = tokenize("let c = 3\nlet d = c + 1").expect("lexes");
    let names: Vec<&TokenType> = tokens.iter().map(|t| &t.kind).filter(|k| matches!(k, TokenType::Ident(n) if n == "c")).collect();
    assert_eq!(names.len(), 2, "{tokens:?}");
    assert!(!tokens.iter().any(|t| matches!(t.kind, TokenType::CStringLit(_))));
    // A `c` that is the end of a longer name, or has a space before the quote, is not the start of a C string.
    for src in ["abc\"x\"", "c \"x\"", "ac\"x\""] {
        let tokens = tokenize(src).expect("lexes");
        assert!(!tokens.iter().any(|t| matches!(t.kind, TokenType::CStringLit(_))), "{src}: {tokens:?}");
        assert!(tokens.iter().any(|t| matches!(t.kind, TokenType::StringLit(_))), "{src}: {tokens:?}");
    }
}

#[test]
fn a_c_string_with_no_closing_quote_a_nul_or_an_unknown_escape_is_a_lexical_error() {
    let unterminated = in_main("    let p = c\"abc\n    println(1)");
    assert_eq!(codes(&unterminated), ["LEX-002"], "{:?}", messages(&unterminated));
    // `\0` would be a NUL byte, which a C string cannot hold; there is no way to write one.
    let nul = in_main("    let p = c\"a\\0b\"\n    println(1)");
    assert_eq!(codes(&nul), ["LEX-005"]);
    assert!(messages(&nul)[0].contains("\\0"), "{:?}", messages(&nul));
    // A plain string keeps an escape it does not know; a C string refuses it.
    let unknown = in_main("    let p = c\"a\\xb\"\n    println(1)");
    assert_eq!(codes(&unknown), ["LEX-005"]);
    assert!(messages(&unknown)[0].contains("\\x"), "{:?}", messages(&unknown));
}

#[test]
fn a_nul_byte_in_the_source_is_refused() {
    let src = in_main("    let p = c\"a\u{0}b\"\n    println(1)");
    assert!(!is_clean(&src));
    assert_eq!(check_source(&src).stage, Stage::Lex);
}

// -- The parser --------------------------------------------------------------------------------------------------------

#[test]
fn a_c_string_can_follow_return_be_an_argument_a_field_and_an_element() {
    let src = "struct S {\n    p: Ptr<u8>\n}\n\n\
fn first() Ptr<u8> {\n    return c\"x\"\n}\n\n\
fn take(p: Ptr<u8>) bool {\n    return p.is_null()\n}\n\n\
fn main() void {\n    let s = S { p = c\"field\" }\n    let ps: List<Ptr<u8>> = List.new()\n    ps.push(c\"element\")\n    println(take(c\"arg\"), take(first()), take(s.p))\n}\n";
    assert!(is_clean(src), "{:?}", messages(src));
}

#[test]
fn return_before_a_c_string_returns_it_and_is_not_a_bare_return() {
    // `can_start_expr` has to list the new token, or this reads as `return` and a dead expression.
    let src = "fn first() Ptr<u8> {\n    return c\"x\"\n}\n\nfn main() void {\n    println(first().is_null())\n}\n";
    assert!(is_clean(src), "{:?}", messages(src));
}

// -- Sema --------------------------------------------------------------------------------------------------------------

#[test]
fn a_c_string_is_a_pointer_to_u8_and_nothing_else() {
    assert!(is_clean(&in_main("    let p: Ptr<u8> = c\"hi\"\n    println(p.is_null())")));
    let as_string = in_main("    let s: string = c\"hi\"\n    println(1)");
    assert_eq!(codes(&as_string), ["TYPE-101"]);
    let msg = &messages(&as_string)[0];
    assert!(msg.contains("`string`") && msg.contains("`Ptr<u8>`"), "{msg}");
    let wider = in_main("    let p: Ptr<u32> = c\"hi\"\n    println(1)");
    assert_eq!(codes(&wider), ["TYPE-101"]);
    let msg = &messages(&wider)[0];
    // Reported on the element types, as for any two pointers (see ptr_type.rs).
    assert!(msg.contains("`u32`") && msg.contains("`u8`"), "{msg}");
}

#[test]
fn a_plain_string_is_not_a_c_string() {
    let src = "fn take(p: Ptr<u8>) bool {\n    return p.is_null()\n}\n\nfn main() void {\n    println(take(\"hi\"))\n}\n";
    assert_eq!(codes(src), ["TYPE-101"]);
    let src = "fn take(s: string) int {\n    return 1\n}\n\nfn main() void {\n    println(take(c\"hi\"))\n}\n";
    assert_eq!(codes(src), ["TYPE-101"]);
}

#[test]
fn a_c_string_has_what_a_pointer_has() {
    // Compare, test for NULL, cast to an address and to another pointer type, as any `Ptr<u8>`.
    let src = in_main("    let a = c\"a\"\n    let b = c\"b\"\n    println(a == b, a.is_null(), a as usize == 0, (a as Ptr<u32>).is_null())");
    assert!(is_clean(&src), "{:?}", messages(&src));
}

// -- The interpreter ---------------------------------------------------------------------------------------------------

fn run_error(source: &str) -> String {
    assert!(is_clean(source), "program should check clean: {:?}", messages(source));
    let tokens = tokenize(source).expect("source should lex");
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
fn the_interpreter_says_a_c_string_exists_only_in_a_native_build() {
    // A c-string literal is a pointer, so it is written in LOW (D31), where a program that goes on to run can have one.
    let src = r#"@tier(low)
fn show() void {
    let p = c"hi"
    println(p.is_null())
}

fn main() void {
    show()
}
"#;
    let msg = run_error(src);
    assert!(msg.contains("a c-string literal is a raw pointer, which exists only in a native build"), "{msg}");
}
