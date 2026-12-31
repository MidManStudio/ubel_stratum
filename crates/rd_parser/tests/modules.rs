//! `summon` across files (docs/MODULE_DESIGN.md).
//!
//! `tests/modules/<name>/main.ubl` are whole programs of several files: a
//! header of `// expect: CODE file line` lines lists every diagnostic of a
//! rejected one, and an accepted one is run, so its `assert`s are checked.
//! The rest of these tests pin one rule each, from sources held in memory.

use std::path::Path;

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::ast::common::TierAnnotation;
use ubel_stratum::ast::root::Item;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::modules::{compile_project, DiskSources, MemorySources, SourceProvider};
use ubel_stratum_rd::{check_project, outline_project, ProjectReport};

/// The code, file and line of every diagnostic.
fn found(report: &ProjectReport) -> Vec<(&'static str, String, usize)> {
    report
        .diagnostics
        .iter()
        .map(|d| {
            let file = report.map.file_of(d.primary_span).map_or("?", |f| f.path.as_str());
            (d.code, file.to_string(), d.primary_span.line)
        })
        .collect()
}

fn codes(files: &[(&str, &str)]) -> Vec<&'static str> {
    let report = check_project("main.ubl", &MemorySources::new(files));
    report.diagnostics.iter().map(|d| d.code).collect()
}

/// Check the program and run it; the error text of whichever failed.
fn run_sources(sources: &dyn SourceProvider) -> Result<(), String> {
    let arena = AstArena::new();
    let project = compile_project(&arena, "main.ubl", sources);
    let report = project.report;
    let Some(checked) = project.checked else { return Err(report.render()) };
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(checked.sema.int_literal_types);
    interp.set_trait_call_sites(checked.sema.trait_call_sites);
    interp.run_program(&checked.program).map_err(|e| format!("{e}"))
}

fn run(files: &[(&str, &str)]) {
    if let Err(e) = run_sources(&MemorySources::new(files)) {
        panic!("{e}");
    }
}

#[test]
fn every_fixture_program_does_what_its_header_says() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/modules");
    let mut seen = 0;
    for dir in std::fs::read_dir(&root).expect("tests/modules") {
        let dir = dir.unwrap().path();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let sources = DiskSources { root: dir.clone() };
        let header = sources.read("main.ubl").expect("main.ubl");
        let mut expected: Vec<(String, String, usize)> = header
            .lines()
            .filter_map(|l| l.strip_prefix("// expect: "))
            .map(|l| {
                let mut words = l.split_whitespace();
                let code = words.next().unwrap().to_string();
                let file = words.next().unwrap().to_string();
                (code, file, words.next().unwrap().parse().unwrap())
            })
            .collect();
        seen += 1;
        if expected.is_empty() {
            assert!(name.starts_with("ok_"), "{name} lists no diagnostics");
            if let Err(e) = run_sources(&sources) {
                panic!("{name}: {e}");
            }
            continue;
        }
        let report = check_project("main.ubl", &sources);
        let mut got: Vec<(String, String, usize)> =
            found(&report).into_iter().map(|(c, f, l)| (c.to_string(), f, l)).collect();
        got.sort();
        expected.sort();
        assert_eq!(got, expected, "{name}:\n{}", report.render());
    }
    assert!(seen >= 4, "only {seen} fixtures");
}

// -- Imports ------------------------------------------------------

const GEO: (&str, &str) = (
    "geo/shape.ubl",
    "pub struct Point { pub x: int }\npub const ONE: int = 1\npub fn make() Point { return Point { x = ONE } }\n",
);

#[test]
fn each_import_form_reaches_the_same_item() {
    for (import, call) in [
        ("summon geo.shape", "shape.make()"),
        ("summon geo.shape as s", "s.make()"),
        ("summon geo.shape.make", "make()"),
        ("summon geo.shape.make as build", "build()"),
        ("from geo.shape summon make", "make()"),
        ("from geo.shape summon make as build", "build()"),
        ("from geo.shape summon [ONE, make]", "make()"),
    ] {
        let main = format!("{import}\nfn main() void {{ assert({call}.x == 1, \"x\") }}\n");
        run(&[("main.ubl", &main), GEO]);
    }
}

#[test]
fn a_missing_module_or_item_is_reported_where_it_is_summoned() {
    let main = "summon geo.nope\nfrom nope summon x\nfrom geo.shape summon nope\nfn main() void { }\n";
    let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", main), GEO]));
    assert_eq!(
        found(&report),
        vec![
            ("NAME-003", "main.ubl".into(), 1),
            ("NAME-003", "main.ubl".into(), 2),
            ("NAME-004", "main.ubl".into(), 3),
        ]
    );
}

#[test]
fn a_renamed_std_builtin_is_local_to_its_module() {
    run(&[
        (
            "main.ubl",
            "summon a\nfrom std.collections summon [List as Other]\n\
             fn main() void { let l: Other<int> = Other.new() assert(a.f() + l.len() == 1, \"n\") }\n",
        ),
        (
            "a.ubl",
            "from std.collections summon [List as Items]\nsummon std.math.abs as size\n\
             pub fn f() int { let l: Items<int> = Items.new() l.push(size(-1)) return l.len() }\n",
        ),
    ]);
    // The other module's name for it does not leak.
    let got = codes(&[
        ("main.ubl", "summon a\nfn main() void { let l = Items.new() a.f() }\n"),
        ("a.ubl", "from std.collections summon [List as Items]\npub fn f() { }\n"),
    ]);
    assert_eq!(got, vec!["NAME-001"]);
}

#[test]
fn a_renamed_collection_is_the_real_type_in_a_linked_program() {
    let entry = ("main.ubl", "summon a\nfn main() void { a.f() }\n");
    for (import, written) in [
        ("std.collections.List as Items", "Items<int>"),
        ("std.collections.Set as Items", "Items<int>"),
        ("std.collections.Queue as Items", "Items<int>"),
        ("std.collections.Stack as Items", "Items<int>"),
        ("std.collections.Dictionary as Items", "Items<int, int>"),
        ("std.collections.List as Items", "Items"),
        ("std.memory.Unique as Items", "Items<int>"),
    ] {
        let module = format!("summon {import}\npub fn f() {{ let x: {written} = 5 }}\n");
        assert_eq!(codes(&[entry, ("a.ubl", &module)]), vec!["TYPE-101"], "{import} {written}");
    }
    // Keys and values keep their order.
    let module = "summon std.collections.Dictionary as Items\n\
                  pub fn f() { let d: Items<int, string> = Dictionary.new() d[1] = \"one\" let s: string = d[1] }\n";
    assert_eq!(codes(&[entry, ("a.ubl", module)]), Vec::<&str>::new());
    // The wrong number of type arguments is still reported.
    let module = "summon std.collections.List as Items\npub fn f(x: Items<int, int>) { }\n";
    assert_eq!(codes(&[entry, ("a.ubl", module)])[0], "TYPE-108");
}

#[test]
fn a_bare_variant_pattern_is_not_taken_for_another_modules_item() {
    run(&[
        (
            "main.ubl",
            "summon a\nenum E { Move { x: int }, Quit }\n\
             fn main() void {\n  a.f()\n  let e = E.Move { x = 1 }\n  match e {\n    Move { x } => assert(x == 1, \"v\"),\n    _ => { },\n  }\n}\n",
        ),
        ("a.ubl", "pub struct Move { pub x: int }\npub fn f() { }\n"),
    ]);
}

#[test]
fn an_unimported_item_of_another_module_is_not_visible() {
    for (main, other) in [
        // The entry module's items are not visible to a module that does not summon it.
        ("summon a\npub fn mine() { }\nfn main() void { a.f() }\n", "pub fn f() { mine() }\n"),
        // Nor a module's items to the entry module by their bare names.
        ("summon a\nfn main() void { f() }\n", "pub fn f() { }\n"),
    ] {
        assert_eq!(codes(&[("main.ubl", main), ("a.ubl", other)]), vec!["NAME-001"], "{main}");
    }
}

#[test]
fn a_type_or_trait_of_another_module_must_be_summoned() {
    let a = ("a.ubl", "pub struct P { pub x: int }\npub trait Show { fn show(self) int }\npub enum E { V }\n");
    for body in [
        "fn main() void { let p: P = 1 }",
        "fn f(x: List<P>) { }\nfn main() void { }",
        "fn f<T: Show>(x: T) { }\nfn main() void { }",
        "fn f(x: dyn Show) { }\nfn main() void { }",
        "struct S { }\nimpl Show for S { fn show(self) int { return 1 } }\nfn main() void { }",
        "fn main() void { match 1 { E.V => { }, _ => { } } }",
    ] {
        let main = format!("summon a\n{body}\n");
        let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", &main), a]));
        assert_eq!(report.diagnostics.first().map(|d| d.code), Some("NAME-001"), "{body}\n{}", report.render());
        assert!(report.render().contains("did you mean `a."), "{}", report.render());
    }
    // A generic parameter of that name is not the module's item.
    run(&[
        ("main.ubl", "summon a\nfn same<P>(x: P) P { return x }\nfn main() void { assert(same(1) == 1, \"g\") }\n"),
        a,
    ]);
    // Nor is a builtin name that another module happens to declare as well.
    run(&[
        (
            "main.ubl",
            "summon a\nfn f<T: PartialEq>(x: T, y: T) bool { return x == y }\nfn main() void { assert(f(1, 1), \"b\") }\n",
        ),
        ("a.ubl", "pub trait PartialEq { fn eq(self) bool }\n"),
    ]);
}

#[test]
fn pub_summon_passes_names_on_and_a_plain_one_does_not() {
    let shape = ("shape.ubl", "pub struct Point { pub x: int }\npub fn make() Point { return Point { x = 4 } }\n");
    run(&[
        ("main.ubl", "summon facade\nfn main() void { let p: facade.shape.Point = facade.make() assert(p.x == 4, \"x\") }\n"),
        ("facade.ubl", "pub summon middle.make\npub summon middle.shape\n"),
        ("middle.ubl", "pub summon shape.make\npub summon shape\n"),
        shape,
    ]);
    let got = codes(&[
        ("main.ubl", "summon facade\nfn main() void { facade.make() }\n"),
        ("facade.ubl", "summon shape.make\n"),
        shape,
    ]);
    assert_eq!(got, vec!["NAME-010"]);
}

#[test]
fn a_cycle_of_re_exports_ends() {
    let got = codes(&[
        ("main.ubl", "from a summon x\nfn main() void { }\n"),
        ("a.ubl", "pub from b summon x\n"),
        ("b.ubl", "pub from a summon x\n"),
    ]);
    assert!(!got.is_empty() && got.iter().all(|c| *c == "NAME-004"), "{got:?}");
}

#[test]
fn an_import_may_not_take_a_name_in_use() {
    for import in [
        "from a summon f as main",       // an item of the module
        "from a summon [f, g as f]",     // another import
        "from a summon f as println",    // a builtin
        "from a summon f as List",       // a builtin type
        "from a summon f as Ordering",   // a prelude name
    ] {
        let main = format!("{import}\nfn main() void {{ }}\n");
        let got = codes(&[("main.ubl", &main), ("a.ubl", "pub fn f() { }\npub fn g() { }\n")]);
        assert_eq!(got, vec!["NAME-002"], "{import}");
    }
}

#[test]
fn a_modules_own_item_hides_a_builtin_only_there() {
    run(&[
        (
            "main.ubl",
            "summon a\nfn main() void { assert(to_string(1) == \"1\", \"the builtin\") assert(a.f() == \"mine 1\", \"own\") }\n",
        ),
        ("a.ubl", "fn to_string(n: int) string { return $\"mine {n}\" }\npub fn f() string { return to_string(1) }\n"),
    ]);
}

#[test]
fn a_local_hides_an_item_and_a_module() {
    run(&[
        (
            "main.ubl",
            "summon a\nfn f() int { return 1 }\n\
             fn main() void {\n  assert(f() == 1, \"item\")\n  let f = 2\n  assert(f == 2, \"local\")\n  \
             let a = 3\n  assert(a == 3, \"local over module\")\n}\n",
        ),
        ("a.ubl", "pub fn g() { }\n"),
    ]);
}

#[test]
fn a_generic_parameter_hides_an_item_of_the_same_name() {
    run(&[
        ("main.ubl", "summon a\nfn main() void { assert(a.f() == 3, \"generic\") }\n"),
        ("a.ubl", "struct T { n: int }\nfn same<T>(x: T) T { return x }\npub fn f() int { return same(3) }\n"),
    ]);
}

#[test]
fn names_inside_holes_and_aliases_are_linked() {
    run(&[
        (
            "main.ubl",
            "summon a\nfn main() void {\n  let p: a.Alias = a.make()\n  \
             assert($\"{p.x} {a.TEN} {a.say()}\" == \"1 10 n=10\", \"holes\")\n}\n",
        ),
        (
            "a.ubl",
            "struct P { pub x: int }\npub type Alias = P\npub const TEN: int = 10\n\
             fn n() int { return TEN }\npub fn make() Alias { return P { x = 1 } }\n\
             pub fn say() string { return $\"n={n()}\" }\n",
        ),
    ]);
    // The alias stands for the module's struct, not for a name nothing declares.
    let got = codes(&[
        ("main.ubl", "summon a\nfn main() void { let p: a.Alias = 5 }\n"),
        ("a.ubl", "struct P { pub x: int }\npub type Alias = P\n"),
    ]);
    assert_eq!(got, vec!["TYPE-101"]);
}

#[test]
fn the_same_names_in_two_modules_stay_apart() {
    let a = ("a.ubl", "pub struct P { pub x: int }\nfn n() int { return 1 }\npub fn make() P { return P { x = n() } }\n");
    let b = ("b.ubl", "pub struct P { pub x: int }\nfn n() int { return 2 }\npub fn make() P { return P { x = n() } }\n");
    run(&[
        ("main.ubl", "summon a\nsummon b\nfn main() void { assert(a.make().x + b.make().x * 10 == 21, \"apart\") }\n"),
        a,
        b,
    ]);
    let report = check_project(
        "main.ubl",
        &MemorySources::new(&[("main.ubl", "summon a\nsummon b\nfn main() void { let p: a.P = b.make() }\n"), a, b]),
    );
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].message, "type mismatch: expected `a::P`, found `b::P`");
}

// -- Visibility ------------------------------------------------------

#[test]
fn a_private_member_is_usable_inside_its_module() {
    run(&[
        ("main.ubl", "summon a.S\nfn main() void { assert(S.make().twice() == 4, \"inside\") }\n"),
        (
            "a.ubl",
            "pub struct S { n: int\n  pub fn make() S { return S { n = 2 } }\n  fn get(self) int { return self.n }\n  \
             pub fn twice(self) int { return self.get() + self.n }\n}\n",
        ),
    ]);
}

#[test]
fn private_members_of_impl_and_extend_blocks_are_private() {
    let lib = (
        "a.ubl",
        "pub struct S { pub n: int }\nimpl S { pub fn new() S { return S { n = 1 } }  fn hidden(self) int { return 1 } }\n\
         extend S { fn also_hidden(self) int { return 2 } }\n\
         trait Secret { fn whisper(self) int }\nimpl Secret for S { fn whisper(self) int { return 3 } }\n",
    );
    for call in ["hidden", "also_hidden", "whisper"] {
        let main = format!("summon a.S\nfn main() void {{ S.new().{call}() }}\n");
        assert_eq!(codes(&[("main.ubl", &main), lib]), vec!["NAME-010"], "{call}");
    }
}

#[test]
fn a_public_trait_makes_its_methods_public() {
    run(&[
        ("main.ubl", "summon a.S\nsummon a.Say\nfn main() void { assert(S { n = 5 }.say() == 5, \"trait\") }\n"),
        ("a.ubl", "pub trait Say { fn say(self) int }\npub struct S { pub n: int }\nimpl Say for S { fn say(self) int { return self.n } }\n"),
    ]);
}

#[test]
fn a_call_reaches_the_method_and_anything_else_the_field() {
    let lib = (
        "a.ubl",
        "pub struct S { side: int\n pub width: int\n pub fn side(self) int { return self.side }\n \
         fn width(self) int { return 0 } }\npub fn make() S { return S { side = 3, width = 4 } }\n",
    );
    run(&[
        ("main.ubl", "summon a\nfn main() void { assert(a.make().side() + a.make().width == 7, \"n\") }\n"),
        lib,
    ]);
    for (used, member) in [
        ("a.make().side", "S.side"),
        ("a.make().width()", "S.width"),
        ("{ let s: a.S? = a.make()\n let w = s?.width()\n 0 }", "S.width"),
    ] {
        let main = format!("summon a\nfn main() void {{ let x = {used} }}\n");
        let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", &main), lib]));
        assert_eq!(report.diagnostics.len(), 1, "{used}: {}", report.render());
        assert_eq!(report.diagnostics[0].message, format!("`{member}` is private to module `a`"), "{used}");
    }
}

#[test]
fn private_members_are_found_inside_a_method_call() {
    let lib = (
        "a.ubl",
        "pub struct S { side: int }\npub fn make() S { return S { side = 3 } }\n",
    );
    for body in [
        "let l: List<int> = List.new() l.push(a.make().side)",
        "let text = a.make().side.to_string()",
    ] {
        let main = format!("summon a\nfn main() void {{ {body} }}\n");
        assert_eq!(codes(&[("main.ubl", &main), lib]), vec!["NAME-010"], "{body}");
    }
}

#[test]
fn a_private_method_of_the_type_is_not_reached_through_a_trait() {
    let got = codes(&[
        ("main.ubl", "summon a.make\nsummon a.Named\nfn main() void { let n = make().name() }\n"),
        (
            "a.ubl",
            "pub struct R { }\nimpl R { fn name(self) string { return \"own\" } }\n\
             pub trait Named { fn name(self) string }\nimpl Named for R { fn name(self) string { return \"trait\" } }\n\
             pub fn make() R { return R { } }\n",
        ),
    ]);
    assert_eq!(got, vec!["NAME-010"]);
}

// -- Traits in scope ------------------------------------------------------

const AREA: (&str, &str) = (
    "lib.ubl",
    "pub trait Area { fn area(self) int\n fn twice(self) int { return self.area() * 2 } }\n\
     pub struct R { pub w: int }\n\
     impl Area for R { fn area(self) int { return self.w } }\n\
     impl Area for int { fn area(self) int { return self } }\n\
     pub fn make() R { return R { w = 3 } }\n\
     pub fn hidden() dyn Area { return R { w = 4 } }\n\
     pub fn bound<T: Area>(x: T) int { return x.area() }\n",
);

#[test]
fn a_traits_method_needs_the_trait_in_scope() {
    for call in [
        "lib.make().area()",
        "lib.make().twice()",
        "5.area()",
        "match 1 { _ => lib.make().area(), }",
        "{ let s = $\"{lib.make().area()}\" 0 }",
    ] {
        let main = format!("summon lib\nfn main() void {{ let x = {call} }}\n");
        assert_eq!(codes(&[("main.ubl", &main), AREA]), vec!["NAME-014"], "{call}");
    }
    let report = check_project(
        "main.ubl",
        &MemorySources::new(&[("main.ubl", "summon lib\nfn main() void { lib.make().area() }\n"), AREA]),
    );
    assert_eq!(report.diagnostics[0].message, "`area` is a method of trait `Area`, which is not summoned here");
    assert_eq!(report.diagnostics[0].suggestion.as_deref(), Some("add `from lib summon Area`"));
}

#[test]
fn a_trait_summoned_by_name_is_in_scope() {
    for import in [
        "summon lib.Area",
        "from lib summon Area",
        "from lib summon Area as Shape",
        "from facade summon Area",
    ] {
        let main = format!(
            "summon lib\n{import}\nfn main() void {{ assert(lib.make().twice() + 5.area() == 11, \"n\") }}\n"
        );
        run(&[("main.ubl", &main), AREA, ("facade.ubl", "pub from lib summon Area\n")]);
    }
}

#[test]
fn a_dyn_value_a_bound_and_a_named_call_need_no_summon() {
    run(&[
        (
            "main.ubl",
            "summon lib\nfn main() void {\n  assert(lib.hidden().area() == 4, \"dyn\")\n  \
             assert(lib.bound(lib.make()) == 3, \"bound\")\n  assert(lib.Area.area(lib.make()) == 3, \"named\")\n}\n",
        ),
        AREA,
    ]);
}

#[test]
fn prelude_traits_and_a_types_own_methods_need_no_summon() {
    run(&[
        (
            "main.ubl",
            "summon lib\nfn main() void {\n  assert(lib.make().to_string() == \"R!\", \"prelude\")\n  \
             assert(lib.make().name() == \"own\", \"the type's own method comes first\")\n}\n",
        ),
        (
            "lib.ubl",
            "pub struct R { }\nimpl Display for R { fn to_string(self) string { return \"R!\" } }\n\
             pub trait Named { fn name(self) string }\nimpl Named for R { fn name(self) string { return \"trait\" } }\n\
             impl R { pub fn name(self) string { return \"own\" } }\npub fn make() R { return R { } }\n",
        ),
    ]);
}

// -- The package line ------------------------------------------------------

#[test]
fn the_package_line_names_the_file() {
    run(&[("main.ubl", "package main\nfn main() void { }\n")]);
    run(&[("main.ubl", "summon x.y\nfn main() void { y.f() }\n"), ("x/y.ubl", "package x.y\npub fn f() { }\n")]);
    assert_eq!(codes(&[("main.ubl", "package other\nfn main() void { }\n")]), vec!["NAME-011"]);
}

#[test]
fn a_package_tier_is_the_default_of_the_file() {
    let main = "@tier(mid) package main\n\
                fn plain() { }\n\
                @tier(high) fn own() { }\n\
                @tier(low) { fn blocked() { } }\n\
                struct S { fn m(self) { } }\n\
                @tier(high) struct T { fn m(self) { } }\n\
                fn main() void { }\n";
    let arena = AstArena::new();
    let project = compile_project(&arena, "main.ubl", &MemorySources::new(&[("main.ubl", main)]));
    let checked = project.checked.expect("clean");
    let mut tiers = Vec::new();
    for item in checked.program.items.iter().filter(|i| !matches!(i, Item::Impl(x) if x.span.is_prelude())) {
        match item {
            Item::Function(f) if !f.span.is_prelude() => tiers.push((f.name.to_string(), f.tier)),
            Item::Struct(s) if !s.span.is_prelude() => {
                for m in s.members {
                    if let ubel_stratum::ast::declarations::StructMember::Method(m) = m {
                        tiers.push((format!("{}.{}", s.name, m.name), m.tier));
                    }
                }
            }
            _ => {}
        }
    }
    let expected = [
        ("plain", TierAnnotation::Mid),
        ("own", TierAnnotation::High),
        ("blocked", TierAnnotation::Low),
        ("S.m", TierAnnotation::Mid),
        ("T.m", TierAnnotation::High),
        ("main", TierAnnotation::Mid),
    ];
    assert_eq!(tiers, expected.map(|(n, t)| (n.to_string(), t)));
}

#[test]
fn only_tier_and_cfg_go_on_the_package_line() {
    run(&[("main.ubl", "@cfg(editor) @cfg_attr(x, inline) package main\nfn main() void { }\n")]);
    assert_eq!(codes(&[("main.ubl", "@inline package main\nfn main() void { }\n")]), vec!["PARSE-004"]);
}

// -- Across files ------------------------------------------------------

#[test]
fn errors_name_the_file_they_are_in() {
    for (other, code) in [
        ("pub fn f() {\n  let x: int = \"no\"\n}\n", "TYPE-101"),
        ("pub fn f() {\n  let x = )\n}\n", "PARSE-001"),
        ("pub fn f() {\n  let x = `\n}\n", "LEX-001"),
        ("pub fn f() {\n  nothing()\n}\n", "NAME-001"),
        ("pub fn f() {\n  let s = $\"{nothing()}\"\n}\n", "NAME-001"),
    ] {
        let report = check_project(
            "main.ubl",
            &MemorySources::new(&[("main.ubl", "summon a\nfn main() void { a.f() }\n"), ("a.ubl", other)]),
        );
        let got = found(&report);
        assert_eq!(got[0], (code, "a.ubl".to_string(), 2), "{other}");
        assert!(report.render().contains("--> a.ubl:2:"), "{}", report.render());
    }
}

#[test]
fn one_file_renders_without_a_file_name() {
    let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", "fn main() void { x }\n")]));
    assert!(report.render().contains("--> 1:18"), "{}", report.render());
}

#[test]
fn an_initialization_cycle_across_modules_is_found() {
    let report = check_project(
        "main.ubl",
        &MemorySources::new(&[
            ("main.ubl", "summon a\npub const X: int = a.Y\nfn main() void { }\n"),
            ("a.ubl", "summon main\npub const Y: int = main.X\n"),
        ]),
    );
    assert_eq!(report.diagnostics[0].code, "NAME-009");
    // The entry module's items read as written.
    assert_eq!(report.diagnostics[0].message, "initialization cycle among `X`, `a::Y`");
}

// -- Entry files and outlines -------------------------------------

#[test]
fn an_entry_in_a_directory_is_named_by_its_path() {
    let files = [
        (
            "game/physics.ubl",
            "package game.physics\nsummon game.vec\npub fn step() int { return vec.length() }\n",
        ),
        // Summoning the entry back reaches the same module, not a second copy.
        (
            "game/vec.ubl",
            "package game.vec\nfrom game.physics summon step\npub fn length() int { return 1 }\n",
        ),
    ];
    let report = check_project("game/physics.ubl", &MemorySources::new(&files));
    assert!(report.is_clean(), "{}", report.render());
    assert_eq!(report.map.files().len(), 2);
}

#[test]
fn an_outline_lists_the_files_of_a_program_without_checking_it() {
    let sources = MemorySources::new(&[
        (
            "main.ubl",
            "summon game.physics\n@cfg(build.test)\nsummon other\nfn main() void { let x: int = \"not checked\" }\n",
        ),
        ("game/physics.ubl", "from game.vec summon length\npub fn step() { }\n"),
        ("game/vec.ubl", "pub fn length() int { return 1 }\n"),
        // Read to see whether `game.physics` is ambiguous, but not summoned.
        ("game.ubl", "pub fn unused() { }\n"),
        ("other.ubl", "fn main() void { }\n"),
    ]);
    let outline = outline_project("main.ubl", &sources);
    assert_eq!(outline.files, vec!["main.ubl", "game/physics.ubl", "game/vec.ubl"]);
    assert!(outline.entry_has_main);

    let outline = outline_project("game/vec.ubl", &sources);
    assert_eq!(outline.files, vec!["game/vec.ubl"]);
    assert!(!outline.entry_has_main);

    let outline = outline_project("missing.ubl", &sources);
    assert!(outline.files.is_empty());
    assert!(!outline.entry_has_main);
}

#[test]
fn the_self_hosted_compiler_runs() {
    // `self-hosted/` is the first real program of several files. Its `main`
    // asserts on the tokens it produces.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../self-hosted");
    if let Err(e) = run_sources(&DiskSources { root }) {
        panic!("{e}");
    }
}

#[test]
fn disk_sources_match_the_case_of_a_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/modules/ok_import_forms");
    let sources = DiskSources { root };
    assert!(sources.read("game/physics.ubl").is_some());
    assert!(sources.read("game/Physics.ubl").is_none());
    assert!(sources.read("Game/physics.ubl").is_none());
}
