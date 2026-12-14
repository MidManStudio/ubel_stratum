//! `extern fn` and `extern type` (docs/FFI_DESIGN.md, decisions D13 to D24; step 1 is the syntax only).
//!
//! The `.ubl` fixtures show whole programs accepted or rejected. These tests pin what they cannot see: the
//! shape the declarations desugar to (the AST has no extern node on purpose), the marker attribute that user
//! code cannot write, that a `@tier(...) { }` block cannot move an extern fn out of LOW, that `safe` stays an
//! ordinary identifier, and that the interpreter refuses an extern program before it runs anything.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::common::{AttrArg, Attribute, TierAnnotation, Visibility};
use ubel_stratum::ast::root::{Item, Program};
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

/// Parse `source` (it must parse) and hand the program to `f`.
fn with_program<R>(source: &str, f: impl FnOnce(&Program<'_>) -> R) -> R {
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string())
        .unwrap_or_else(|_| panic!("source should parse"));
    f(&program)
}

/// The last `n` items: every parsed program has the prelude's items (traits and `Ordering`) in front of the
/// program's own.
fn tail<'a>(p: &'a Program<'a>, n: usize) -> &'a [Item<'a>] {
    &p.items[p.items.len() - n..]
}

/// The stage a program stops at and the codes it reports, in order.
fn codes(source: &str) -> (Stage, Vec<&'static str>) {
    let report = check_source(source);
    let codes = report.diagnostics.iter().map(|d| d.code).collect();
    (report.stage, codes)
}

fn is_clean(source: &str) -> bool {
    matches!(check_source(source).stage, Stage::Clean)
}

fn marker<'a>(attrs: &'a [Attribute<'a>]) -> Option<&'a Attribute<'a>> {
    attrs.iter().find(|a| a.name == "extern")
}

// -- The desugaring ------------------------------------------------------

#[test]
fn an_extern_fn_is_an_empty_low_function_with_the_marker() {
    with_program("extern fn labs(x: i64) i64\n", |p| {
        let Item::Function(f) = tail(p, 1)[0] else { panic!("expected a function") };
        assert_eq!(f.name, "labs");
        assert_eq!(f.tier, TierAnnotation::Low);
        assert!(f.body.is_empty(), "an extern fn has an empty body");
        assert_eq!(f.params.len(), 1);
        assert!(f.return_type.is_some());
        assert!(!f.is_async);
        assert_eq!(f.visibility, Visibility::Private);
        let m = marker(f.attributes).expect("the extern marker");
        assert!(m.args.is_empty(), "a plain extern fn has no marker argument");
        let tier = f.attributes.iter().find(|a| a.name == "tier").expect("a synthesized @tier(low)");
        assert!(matches!(tier.args, [AttrArg::Ident("low")]));
    });
}

#[test]
fn safe_extern_fn_puts_safe_in_the_marker() {
    with_program("safe extern fn cbrt(x: f64) f64\n", |p| {
        let Item::Function(f) = tail(p, 1)[0] else { panic!("expected a function") };
        let m = marker(f.attributes).expect("the extern marker");
        assert!(matches!(m.args, [AttrArg::Ident("safe")]));
    });
}

#[test]
fn pub_goes_before_safe_and_is_kept() {
    with_program("pub safe extern fn cbrt(x: f64) f64\npub extern fn labs(x: i64) i64\n", |p| {
        for item in tail(p, 2) {
            let Item::Function(f) = *item else { panic!("expected a function") };
            assert_eq!(f.visibility, Visibility::Public);
        }
    });
}

#[test]
fn an_extern_fn_without_a_result_has_no_return_type() {
    with_program("extern fn srand(seed: u32)\n", |p| {
        let Item::Function(f) = tail(p, 1)[0] else { panic!("expected a function") };
        assert!(f.return_type.is_none());
    });
}

#[test]
fn a_declaration_without_a_result_does_not_swallow_the_next_fn() {
    // The result type has no arrow and `fn(...)` is a type: only a result on the line of the `)` counts.
    let src = "extern fn srand(seed: u32)\nfn double(x: i64) i64 {\n    x * 2\n}\nextern fn rand() i32\n";
    with_program(src, |p| {
        let Item::Function(a) = tail(p, 3)[0] else { panic!("expected a function") };
        let Item::Function(b) = tail(p, 3)[1] else { panic!("expected a function") };
        assert_eq!(a.name, "srand");
        assert!(a.return_type.is_none());
        assert_eq!(b.name, "double");
        assert!(!b.body.is_empty());
    });
}

#[test]
fn other_attributes_are_kept_and_the_marker_comes_last() {
    with_program("@link_name(\"labs\")\nextern fn c_labs(x: i64) i64\n", |p| {
        let Item::Function(f) = tail(p, 1)[0] else { panic!("expected a function") };
        assert!(f.attributes.iter().any(|a| a.name == "link_name"));
        assert_eq!(f.attributes.last().map(|a| a.name), Some("extern"));
    });
}

#[test]
fn an_extern_type_is_a_struct_with_no_members_and_the_marker() {
    with_program("extern type Handle\n", |p| {
        let Item::Struct(s) = tail(p, 1)[0] else { panic!("expected a struct") };
        assert_eq!(s.name, "Handle");
        assert!(s.members.is_empty());
        assert!(s.generic_params.is_empty());
        assert!(!s.is_edge);
        assert!(marker(s.attributes).is_some());
    });
}

#[test]
fn a_tier_block_cannot_move_an_extern_fn_out_of_low() {
    let src = "@tier(mid) {\n    extern fn labs(x: i64) i64\n    fn double(x: i64) i64 {\n        x * 2\n    }\n}\n";
    with_program(src, |p| {
        let Item::Function(ext) = tail(p, 2)[0] else { panic!("expected a function") };
        let Item::Function(own) = tail(p, 2)[1] else { panic!("expected a function") };
        assert_eq!(ext.tier, TierAnnotation::Low, "the extern fn keeps LOW");
        assert_eq!(own.tier, TierAnnotation::Mid, "an ordinary function in the block takes the block's tier");
    });
}

// -- The marker cannot be written by hand --------------------------------

#[test]
fn the_extern_marker_cannot_be_forged_with_an_attribute() {
    // PARSE-001 at the attribute (`extern` is a keyword, not an identifier). Recovery then stops at `extern` and
    // reads it with the `fn` after it as an extern fn, which has a body: PARSE-004.
    let (stage, codes) = codes("@extern\nfn labs(x: i64) i64 {\n    x\n}\n");
    assert!(!matches!(stage, Stage::Clean));
    assert_eq!(codes, vec!["PARSE-001", "PARSE-004"]);
}

// -- What stays an identifier --------------------------------------------

#[test]
fn safe_is_an_ordinary_identifier_everywhere_else() {
    let src = "fn safe(x: i64) i64 {\n    x\n}\n\nfn main() void {\n    let unsafe_total = safe(1)\n    let safe = 2\n    println(safe + unsafe_total)\n}\n";
    assert!(is_clean(src));
}

#[test]
fn extern_is_now_a_keyword() {
    assert!(!is_clean("fn main() void {\n    let extern = 1\n    println(extern)\n}\n"));
}

// -- The declarations are accepted by the checker ------------------------

#[test]
fn a_program_that_declares_and_calls_externs_checks_clean() {
    let src = "\
extern fn labs(x: i64) i64
safe extern fn cbrt(x: f64) f64
@link_name(\"labs\")
extern fn c_labs(x: i64) i64

@tier(low)
fn main() void {
    let a = unsafe { labs(-3) }
    let b = cbrt(27.0 as f64)
    let c = unsafe { c_labs(-4) }
    println(a + c)
    println(b)
}
";
    assert!(is_clean(src));
}

// -- What is refused ------------------------------------------------------

#[test]
fn an_extern_fn_with_a_body_is_reported_once() {
    let (stage, codes) = codes("extern fn labs(x: i64) i64 {\n    x\n}\n");
    assert!(!matches!(stage, Stage::Clean));
    assert_eq!(codes.len(), 1, "one report, got {:?}", codes);
}

#[test]
fn a_tier_other_than_low_on_an_extern_fn_is_reported_once() {
    for tier in ["mid", "high"] {
        let (stage, codes) = codes(&format!("@tier({})\nextern fn labs(x: i64) i64\n", tier));
        assert!(!matches!(stage, Stage::Clean), "@tier({}) must be refused", tier);
        assert_eq!(codes.len(), 1, "one report for @tier({}), got {:?}", tier, codes);
    }
    assert!(is_clean("@tier(low)\nextern fn labs(x: i64) i64\n"), "the redundant spelling is fine");
}

#[test]
fn a_parameter_without_a_type_is_reported_once() {
    let (stage, codes) = codes("extern fn labs(x) i64\n");
    assert!(!matches!(stage, Stage::Clean));
    assert_eq!(codes.len(), 1, "one report, got {:?}", codes);
}

#[test]
fn an_extern_type_takes_nothing_after_its_name() {
    for src in [
        "extern type Handle {\n    id: i64\n}\n",
        "extern type Handle = i64\n",
        "extern type Handle<T>\n",
    ] {
        let (stage, codes) = codes(src);
        assert!(!matches!(stage, Stage::Clean), "must be refused: {}", src);
        assert_eq!(codes, vec!["PARSE-004"], "the explicit diagnostic, once, for {:?}", src);
    }
    assert!(is_clean("extern type Handle\n"));
}

#[test]
fn safe_does_not_apply_to_a_type_or_stand_alone() {
    assert!(!is_clean("safe extern type Handle\n"));
    assert!(!is_clean("safe fn labs(x: i64) i64 {\n    x\n}\n"));
}

#[test]
fn async_and_generics_are_refused_on_an_extern_fn_with_one_report_each() {
    for src in ["extern async fn labs(x: i64) i64\n", "extern fn identity<T>(x: T) T\n"] {
        let (stage, codes) = codes(src);
        assert!(!matches!(stage, Stage::Clean), "must be refused: {}", src);
        assert_eq!(codes.len(), 1, "one report for {:?}, got {:?}", src, codes);
    }
}

#[test]
fn recovery_after_a_broken_item_does_not_swallow_an_extern() {
    // Each head is an item that cannot be parsed (one report). The `extern` behind it must still start an item:
    // if recovery skipped it, the `fn` after it would be read as an ordinary function that lacks a body.
    for head in ["static\n", "struct\n", "impl\n", "trait\n", "enum\n"] {
        let src = format!("{}extern fn labs(x: i64) i64\n", head);
        let (stage, codes) = codes(&src);
        assert!(!matches!(stage, Stage::Clean));
        assert_eq!(codes.len(), 1, "one report for {:?}, got {:?}", head, codes);
    }
}

#[test]
fn recovery_from_a_broken_import_stops_at_an_extern() {
    for head in ["summon\n", "from\n"] {
        let src = format!("{}extern fn labs(x: i64) i64\n", head);
        let (stage, codes) = codes(&src);
        assert!(!matches!(stage, Stage::Clean));
        assert_eq!(codes.len(), 1, "one report for {:?}, got {:?}", head, codes);
    }
}

#[test]
fn the_keyword_table_knows_extern() {
    // The lexer matches `#[token("extern")]` first, so the table is only the identifier fallback; it must
    // still agree.
    use ubel_stratum::lexer::{keywords::get_keyword, TokenType};
    assert_eq!(get_keyword("extern"), Some(TokenType::Extern));
    assert_eq!(get_keyword("safe"), None, "`safe` is contextual, not a keyword");
}

#[test]
fn recovery_stops_at_the_next_extern_declaration() {
    // The error is at the `{` of the type; recovery must stop at the `extern` after the braces, not skip it and
    // read the `fn` behind it as an ordinary function that lacks a body (a second report).
    let (stage, codes) = codes("extern type Handle {\n    id: i64\n}\nextern fn labs(x: i64) i64\n");
    assert!(!matches!(stage, Stage::Clean));
    assert_eq!(codes.len(), 1, "one report, got {:?}", codes);
}

#[test]
fn a_fallible_result_is_refused_on_an_extern_fn() {
    let (stage, codes) = codes("extern fn labs(x: i64) i64!\n");
    assert!(!matches!(stage, Stage::Clean));
    assert_eq!(codes.len(), 1, "one report, got {:?}", codes);
}

// -- The interpreter refuses before it runs anything -----------------------

#[test]
fn the_interpreter_refuses_an_extern_program_before_running_anything() {
    let src = "extern fn labs(x: i64) i64\n\nfn main() void {\n    println(\"started\")\n}\n";
    assert!(is_clean(src), "the checker accepts it");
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

    let msg = result.expect_err("an extern program must not run");
    assert!(msg.contains("labs"), "the message names the declaration: {}", msg);
    assert!(msg.contains("ubel build"), "the message says what to do: {}", msg);
    assert_eq!(output, "", "nothing ran, not even main");
}

#[test]
fn the_interpreter_refuses_an_extern_type_too() {
    let src = "extern type Handle\n\nfn main() void {\n    println(\"started\")\n}\n";
    assert!(is_clean(src), "the checker accepts it");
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

    let msg = result.expect_err("an extern type must not run either");
    assert!(msg.contains("Handle"), "the message names the declaration: {}", msg);
    assert_eq!(output, "", "nothing ran");
}
