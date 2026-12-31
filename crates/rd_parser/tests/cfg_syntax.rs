//! The syntax of `@cfg` and `@cfg_attr` (docs/CFG_DESIGN.md). Syntax only: nothing evaluates a predicate.
//!
//! The `.ubl` fixtures show whole programs accepted or rejected. These tests pin what they cannot see:
//! the shape of each predicate in the AST, where the attributes of a position and of a block end up, and
//! that a rejected attribute never takes the item after it away.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::common::{AttrArg, AttrOp, AttrValue, Attribute};
use ubel_stratum::ast::declarations::{EnumVariantPayload, StructMember, TraitItem};
use ubel_stratum::ast::root::{Item, Program};
use ubel_stratum_rd::{check_source, Stage};

/// Parse `source` (it must parse) and hand the program to `f`.
fn with_program<R>(source: &str, f: impl FnOnce(&Program<'_>) -> R) -> R {
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string())
        .unwrap_or_else(|_| panic!("source should parse: {source}"));
    f(&program)
}

/// The last item: every parsed program has the prelude's items in front of its own.
fn last<'a>(p: &Program<'a>) -> Item<'a> {
    p.items[p.items.len() - 1]
}

/// The line and code of every diagnostic.
fn errors(source: &str) -> Vec<(usize, &'static str)> {
    let report = check_source(source);
    assert_eq!(report.stage, Stage::Parse, "{source}");
    report.diagnostics.iter().map(|d| (d.primary_span.line as usize, d.code)).collect()
}

/// One predicate written out in full, so a whole tree compares as one string.
fn show(arg: &AttrArg) -> String {
    match arg {
        AttrArg::Ident(n) => n.to_string(),
        AttrArg::Str(s) => format!("{s:?}"),
        AttrArg::Int(n) => n.to_string(),
        AttrArg::Bool(b) => b.to_string(),
        AttrArg::Named { key, op, value } => {
            let op = match op {
                AttrOp::Eq => "=",
                AttrOp::Ne => "!=",
                AttrOp::Lt => "<",
                AttrOp::Le => "<=",
                AttrOp::Gt => ">",
                AttrOp::Ge => ">=",
            };
            let value = match value {
                AttrValue::Str(s) => format!("{s:?}"),
                AttrValue::Int(n) => n.to_string(),
                other => format!("{other:?}"),
            };
            format!("{key}{op}{value}")
        }
        AttrArg::Nested { name, args } => format!("{name}({})", list(args)),
    }
}

fn list(args: &[AttrArg]) -> String {
    args.iter().map(show).collect::<Vec<_>>().join(", ")
}

fn written(attrs: &[Attribute]) -> Vec<String> {
    attrs.iter().map(|a| format!("{}({})", a.name, list(a.args))).collect()
}

/// The predicate of `@cfg(<predicate>)` on a function, as the parser read it.
fn predicate(text: &str) -> String {
    with_program(&format!("@cfg({text})\nfn f() {{ }}\n"), |p| {
        let Item::Function(f) = last(p) else { panic!("expected a function") };
        assert_eq!(f.name, "f");
        assert_eq!(f.attributes.len(), 1);
        assert_eq!(f.attributes[0].args.len(), 1, "one predicate");
        show(&f.attributes[0].args[0])
    })
}

// -- Predicates ------------------------------------------------------

#[test]
fn every_predicate_form_reads_back_as_written() {
    for text in [
        "true",
        "false",
        "editor",
        "feature.editor",
        "editor.enabled",
        "not(build.test)",
        "any()",
        "all()",
        "all(true, false)",
        "not(any(editor, not(all(x, y))))",
        "feature=\"editor\"",
        "target.os=\"linux\"",
        "target.os.family=\"unix\"",
        "target.os.version>=\"13.2\"",
        "target.os.api_level<24",
        "target.os.api_level<=24",
        "target.os.api_level>24",
        "target.cpu.arch=\"x86_64\"",
        "target.cpu.model=\"skylake\"",
        "target.cpu.feature=\"avx2\"",
        "target.cpu.pointer_width=64",
        "target.cpu.endian=\"little\"",
        "target.cpu.atomic=\"ptr\"",
        "target.cpu.atomic_aligned=\"64\"",
        "target.abi=\"gnu\"",
        "target.abi.variant=\"sim\"",
        "target.vendor=\"apple\"",
        "target.object_format=\"elf\"",
        "target.triple=\"x86_64-unknown-linux-gnu\"",
        "build.profile=\"shipping\"",
        "build.debug_assertions",
        "build.test",
        "build.panic=\"abort\"",
        "mid_engine.render=\"vulkan\"",
    ] {
        assert_eq!(predicate(text), text);
    }
    assert_eq!(predicate("target.os==\"linux\""), "target.os=\"linux\"");
    assert_eq!(predicate("target.os!=\"windows\""), "target.os!=\"windows\"");
}

#[test]
fn a_trailing_comma_is_allowed_everywhere_a_list_is() {
    assert_eq!(predicate("all(a, b,)"), "all(a, b)");
    assert_eq!(predicate("any(a,)"), "any(a)");
    assert_eq!(predicate("not(a,)"), "not(a)");
    assert_eq!(predicate("a,"), "a");
}

#[test]
fn cfg_attr_holds_the_predicate_first_then_each_attribute() {
    let src = "@cfg_attr(build.test, inline, derive(PartialEq), tier(low), cfg(not(x)), cfg_attr(y, doc(\"d\")),)\n\
               fn f() { }\n";
    with_program(src, |p| {
        let Item::Function(f) = last(p) else { panic!("expected a function") };
        assert_eq!(
            written(f.attributes),
            vec!["cfg_attr(build.test, inline, derive(PartialEq), tier(low), cfg(not(x)), cfg_attr(y, doc(\"d\")))"]
        );
    });
}

// -- Positions ------------------------------------------------------

#[test]
fn imports_take_cfg_alone_and_in_blocks() {
    let src = "@cfg(a)\nsummon std.io.println\n\
               @cfg(b) {\n  summon std.math.sqrt\n  @cfg(c) from std.math summon abs\n  @cfg(d) { summon std.math.min }\n}\n\
               summon std.math.max\n";
    with_program(src, |p| {
        let got: Vec<Vec<String>> = p.imports.iter().map(|i| written(i.attributes)).collect();
        assert_eq!(
            got,
            vec![
                vec!["cfg(a)".to_string()],
                vec!["cfg(b)".to_string()],
                vec!["cfg(c)".to_string(), "cfg(b)".to_string()],
                vec!["cfg(d)".to_string(), "cfg(b)".to_string()],
                vec![],
            ]
        );
    });
}

#[test]
fn fields_properties_and_methods_of_a_struct_keep_the_attributes() {
    let src = "struct S {\n  @cfg(a) x: int\n  @cfg(b) { y: int  @cfg(c) fn f(self) { } }\n  z: int\n}\n";
    with_program(src, |p| {
        let Item::Struct(s) = last(p) else { panic!("expected a struct") };
        let got: Vec<Vec<String>> = s
            .members
            .iter()
            .map(|m| match m {
                StructMember::Field(f) => written(f.attributes),
                StructMember::Property(pr) => written(pr.attributes),
                StructMember::Method(m) => written(m.attributes),
            })
            .collect();
        assert_eq!(
            got,
            vec![
                vec!["cfg(a)".to_string()],
                vec!["cfg(b)".to_string()],
                vec!["cfg(c)".to_string(), "cfg(b)".to_string()],
                vec![],
            ]
        );
    });
}

#[test]
fn variants_and_their_fields_keep_the_attributes() {
    let src = "enum E {\n  One,\n  @cfg(a) Two,\n  @cfg(b) { Three, Four }\n  Five { @cfg(c) x: int, y: int }\n}\n";
    with_program(src, |p| {
        let Item::Enum(e) = last(p) else { panic!("expected an enum") };
        let got: Vec<(&str, Vec<String>)> = e.variants.iter().map(|v| (v.name, written(v.attributes))).collect();
        assert_eq!(
            got,
            vec![
                ("One", vec![]),
                ("Two", vec!["cfg(a)".to_string()]),
                ("Three", vec!["cfg(b)".to_string()]),
                ("Four", vec!["cfg(b)".to_string()]),
                ("Five", vec![]),
            ]
        );
        let EnumVariantPayload::Struct(fields) = e.variants[4].payload else { panic!("expected fields") };
        assert_eq!(written(fields[0].attributes), vec!["cfg(c)"]);
        assert!(fields[1].attributes.is_empty());
    });
}

#[test]
fn trait_items_keep_the_attributes() {
    let src = "trait T {\n  @cfg(a) type Out\n  @cfg(b) { fn f(self) int  fn g(self) int { return 1 } }\n}\n";
    with_program(src, |p| {
        let Item::Trait(t) = last(p) else { panic!("expected a trait") };
        let got: Vec<Vec<String>> = t
            .items
            .iter()
            .map(|i| match i {
                TraitItem::AssociatedType { attributes, .. } => written(attributes),
                TraitItem::MethodSig(s) => written(s.attributes),
                TraitItem::DefaultMethod(m) => written(m.attributes),
            })
            .collect();
        assert_eq!(
            got,
            vec![vec!["cfg(a)".to_string()], vec!["cfg(b)".to_string()], vec!["cfg(b)".to_string()]]
        );
    });
}

#[test]
fn impl_and_extend_bodies_group_methods() {
    for head in ["impl S", "extend S"] {
        let src = format!("{head} {{\n  @cfg(a) {{\n    fn f(self) {{ }}\n    @cfg(b) {{ fn g(self) {{ }} }}\n  }}\n  fn h(self) {{ }}\n}}\n");
        with_program(&src, |p| {
            let methods = match last(p) {
                Item::Impl(i) => i.methods,
                Item::Extend(e) => e.methods,
                _ => panic!("expected a block of methods"),
            };
            let got: Vec<(&str, Vec<String>)> = methods.iter().map(|m| (m.name, written(m.attributes))).collect();
            assert_eq!(
                got,
                vec![
                    ("f", vec!["cfg(a)".to_string()]),
                    ("g", vec!["cfg(b)".to_string(), "cfg(a)".to_string()]),
                    ("h", vec![]),
                ],
                "{head}"
            );
        });
    }
}

// -- Rejected forms ------------------------------------------------------

#[test]
fn every_bad_predicate_is_one_diagnostic() {
    for (text, code) in [
        ("@cfg", "PARSE-004"),
        ("@cfg()", "PARSE-004"),
        ("@cfg_attr", "PARSE-004"),
        ("@cfg_attr()", "PARSE-004"),
        ("@cfg_attr(a)", "PARSE-004"),
        ("@cfg_attr(a, @inline)", "PARSE-004"),
        ("@cfg_attr(a, tier)", "PARSE-004"),
        ("@cfg_attr(a, cfg)", "PARSE-004"),
        ("@cfg_attr(a, cfg(x, y))", "PARSE-004"),
        ("@cfg_attr(a, 1)", "PARSE-001"),
        ("@cfg(a, b)", "PARSE-004"),
        ("@cfg(not())", "PARSE-004"),
        ("@cfg(not(a, b))", "PARSE-004"),
        ("@cfg(not)", "PARSE-004"),
        ("@cfg(any)", "PARSE-004"),
        ("@cfg(all = \"x\")", "PARSE-004"),
        ("@cfg(some(a))", "PARSE-004"),
        ("@cfg(a = b)", "PARSE-001"),
        ("@cfg(a = true)", "PARSE-001"),
        ("@cfg(a b)", "PARSE-001"),
        ("@cfg(a.)", "PARSE-001"),
        ("@cfg(1)", "PARSE-001"),
        ("@cfg(all(a b))", "PARSE-001"),
    ] {
        let src = format!("{text}\nfn f() {{ }}\nfn main() {{ }}\n");
        let got: Vec<&str> = errors(&src).into_iter().map(|(_, c)| c).collect();
        assert_eq!(got, vec![code], "{text}");
    }
}

/// The item after a rejected attribute has a mistake of its own on line 2: that second diagnostic is
/// only there if the item was parsed. (With the `)` missing, the first one is on line 2 too.)
#[test]
fn a_rejected_attribute_does_not_take_the_next_item_with_it() {
    for attr in ["@cfg()", "@cfg(a b)", "@cfg(not(a, b))", "@cfg_attr(a, x(1 2))", "@cfg(a"] {
        for item in [
            "const P = )",
            "static P: int = )",
            "type P = )",
            "async fn p( { }",
            "struct P { x: ) }",
        ] {
            let src = format!("{attr}\n{item}\nfn main() {{ }}\n");
            let got = errors(&src);
            assert!(got.len() >= 2 && got.iter().any(|(line, _)| *line == 2), "{attr} / {item}: {got:?}");
        }
    }
}

#[test]
fn a_rejected_attribute_in_a_body_keeps_the_member() {
    for src in [
        "struct S {\n  @cfg(a b) x: )\n}\n",
        "enum E {\n  @cfg(a b) V(int) = )\n}\n",
        "impl S {\n  @cfg(a b)\n  fn f(self) ) { }\n}\n",
    ] {
        assert!(errors(src).len() >= 2, "{src}: {:?}", errors(src));
    }
}

#[test]
fn a_rejected_attribute_before_a_block_is_reported_once() {
    for src in [
        "@cfg(a b) {\n  fn f() { }\n  fn g() { }\n}\nfn main() { }\n",
        "@cfg(a b) {\n  summon std.io.println\n}\nfn main() { }\n",
        "impl S {\n  @cfg(a b) {\n    fn f(self) { }\n  }\n}\n",
    ] {
        assert_eq!(errors(src).len(), 1, "{src}: {:?}", errors(src));
    }
}

#[test]
fn only_cfg_is_taken_on_imports_fields_variants_and_body_blocks() {
    for src in [
        "@inline\nsummon std.io.println\nfn main() { }\n",
        "struct S {\n  @inline x: int\n}\n",
        "enum E {\n  @doc(\"d\") V\n}\n",
        "enum E {\n  V { @inline x: int }\n}\n",
        "impl S {\n  @tier(low) {\n    fn f(self) { }\n  }\n}\n",
        "trait T {\n  @inline {\n    fn f(self)\n  }\n}\n",
    ] {
        let got: Vec<&str> = errors(src).into_iter().map(|(_, c)| c).collect();
        assert_eq!(got, vec!["PARSE-004"], "{src}");
    }
}

#[test]
fn cfg_attr_is_taken_wherever_only_cfg_is() {
    let src = "@cfg_attr(a, doc(\"d\"))\nsummon std.io.println\n\
               struct S {\n  @cfg_attr(b, x) f: int\n  @cfg_attr(c, x) { g: int }\n}\n\
               enum E {\n  @cfg_attr(d, x) V\n  W { @cfg_attr(e, x) n: int }\n}\n";
    with_program(src, |p| assert_eq!(p.imports.len(), 1));
}

#[test]
fn a_block_of_imports_holds_no_items() {
    let got = errors("@cfg(a) {\n  summon std.io.println\n  fn f() { }\n}\nfn main() { }\n");
    assert_eq!(got, vec![(3, "PARSE-001")]);
}

#[test]
fn unclosed_blocks_and_lists_are_reported() {
    for src in [
        "@cfg(a) {\n  summon std.io.println\n",
        "struct S {\n  @cfg(a) {\n    x: int\n",
        "@cfg(a",
        "@cfg(any(a, b)",
    ] {
        assert!(errors(src).iter().any(|(_, c)| *c == "PARSE-003"), "{src}: {:?}", errors(src));
    }
}

#[test]
fn nesting_is_bounded_instead_of_overflowing() {
    let deep = 20_000;
    let not = format!("@cfg({}x{})\nfn f() {{ }}\n", "not(".repeat(deep), ")".repeat(deep));
    let added = format!("@cfg_attr(a, {}inline{})\nfn f() {{ }}\n", "cfg_attr(a, ".repeat(deep), ")".repeat(deep));
    let custom = format!("@x({}y{})\nfn f() {{ }}\n", "z(".repeat(deep), ")".repeat(deep));
    for src in [not, added, custom] {
        assert_eq!(errors(&src).iter().map(|e| e.1).collect::<Vec<_>>(), vec!["PARSE-006"]);
    }
}
