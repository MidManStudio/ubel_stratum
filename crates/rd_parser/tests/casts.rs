//! What `as` may do: every legal pair gives a value of the target type, and
//! every other pair is `TYPE-159`.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::builtins::global::io;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::check_source;
use ubel_stratum_rd::modules::{compile_project, MemorySources};

/// Check and run `source`; its `assert`s are the expectations.
fn runs(source: &str) {
    let arena = AstArena::new();
    let project = compile_project(&arena, "main.ubl", &MemorySources::new(&[("main.ubl", source)]));
    assert!(project.report.is_clean(), "{}", project.report.render());
    let checked = project.checked.expect("a clean program has a checked tree");
    io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(checked.sema.int_literal_types);
    interp.set_trait_call_sites(checked.sema.trait_call_sites);
    let result = interp.run_program(&checked.program);
    io::take_captured_output();
    if let Err(message) = result {
        panic!("{message}");
    }
}

/// The codes of `body` inside `main`, after `items`.
fn codes(items: &str, body: &str) -> Vec<String> {
    let source = format!("{items}\nfn main() void {{\n{body}\n}}\n");
    check_source(&source).diagnostics.iter().map(|d| d.code.to_string()).collect()
}

const ITEMS: &str = "
struct P { x: int }
enum Color { Red, Green }
trait Named { fn name(self) string }
trait Shape: Named { fn area(self) int }
trait Other { fn other(self) int }
struct C { }
impl Named for C { fn name(self) string { return \"c\" } }
impl Shape for C { fn area(self) int { return 1 } }
";

#[test]
fn every_value_the_checker_refuses_to_cast() {
    let refused = [
        ("struct from a number", "let v = 5 as P"),
        ("enum from a number", "let v = 7 as Color"),
        ("number from an enum", "let v = Color.Red as int"),
        ("number from a struct", "let v = P { x = 1 } as int"),
        ("bool from a number", "let v = 1 as bool"),
        ("bool from a string", "let v = \"x\" as bool"),
        ("bool from a float", "let v = 1.5 as bool"),
        ("float from a bool", "let v = true as double"),
        ("float from a char", "let v = 'a' as double"),
        ("float from a string", "let v = \"1.5\" as double"),
        ("char from an int", "let n = 65\nlet v = n as char"),
        ("char from a literal too large", "let v = 256 as char"),
        ("char from a negative literal", "let v = -1 as char"),
        ("char from a float", "let v = 1.5 as char"),
        ("char from a string", "let v = \"a\" as char"),
        ("one list as another", "let l: List<int> = List.new()\nlet v = l as List<string>"),
        ("null as a number", "let v = null as int"),
        ("an optional as a struct", "let o: int? = 1\nlet v = o as P?"),
        ("a trait object as its type", "let s = C { } as dyn Shape\nlet v = s as C"),
        ("a trait object as another trait", "let s = C { } as dyn Shape\nlet v = s as dyn Other"),
        ("a number as a wrapped trait object", "let v = 5 as Unique<dyn Shape>"),
    ];
    for (what, body) in refused {
        assert_eq!(codes(ITEMS, body), vec!["TYPE-159"], "{what}");
    }
}

#[test]
fn casts_that_give_a_real_value() {
    let legal = [
        "let v = 1 as double",
        "let v = 1.5 as u8",
        "let v = true as i64",
        "let v = 'a' as u32",
        "let v = 65 as char",
        "let n: u8 = 65\nlet v = n as char",
        "let v = \"12\" as int",
        "let v = Color.Red as string",
        "let v = P { x = 1 } as string",
        "let v = Color.Red as Color",
        "let o: int? = 1\nlet v = o as double",
        "let v = 5 as int?",
        "let v = null as int?",
        "let s = C { } as dyn Shape\nlet v = s as dyn Named",
        "let v = C { } as dyn Shape?",
        "let l: List<int> = List.new()\nlet v = l as List<int>",
        "let o: int? = 1\nlet v = o as double?",
    ];
    for body in legal {
        assert_eq!(codes(ITEMS, body), Vec::<String>::new(), "{body}");
    }
}

#[test]
fn an_optional_of_a_type_that_cannot_be_cast_stays_refused() {
    assert_eq!(codes(ITEMS, "let o: Color? = Color.Red\nlet v = o as int"), vec!["TYPE-159"]);
    assert_eq!(codes(ITEMS, "let o: int? = 1\nlet v = o as bool?"), vec!["TYPE-159"]);
}

#[test]
fn a_cast_is_judged_once_the_type_of_the_value_is_known() {
    // The element type of the list is settled by the `push`, which is after
    // both casts.
    let body = |to: &str| {
        format!("let l = List.new()\nfor x in l {{ let v = x as {to} }}\nl.push(1)")
    };
    assert!(codes("", &body("double")).is_empty());
    assert_eq!(codes("", &body("bool")), vec!["TYPE-159"]);
}

#[test]
fn a_generic_value_casts_only_to_itself_or_to_text() {
    let ok = "fn f<T>(x: T) string { let y = x as T\n return y as string }";
    assert!(codes(ok, "").is_empty());
    assert_eq!(codes("fn f<T>(x: T) int { return x as int }", ""), vec!["TYPE-159"]);
}

#[test]
fn the_pointer_and_handle_casts_of_the_ffi_are_left_to_it() {
    let items = "
extern type Counter
@tier(low)
fn f(c: Counter, n: usize) usize {
    let back = n as Counter
    return c as usize
}
";
    assert!(codes(items, "").is_empty());
    // A handle is not a struct to be made from text.
    assert_eq!(codes("extern type Counter", "let v = \"x\" as Counter"), vec!["TYPE-159"]);
}

#[test]
fn the_message_names_both_types_and_says_what_to_write() {
    let report = check_source("fn main() void { let n = 1\n let v = n as bool }\n");
    let diagnostic = &report.diagnostics[0];
    assert_eq!(diagnostic.message, "cannot cast `int` to `bool` with `as`");
    assert_eq!(diagnostic.suggestion.as_deref(), Some("compare instead, for example `x != 0`"));
    assert_eq!(diagnostic.primary_span.line, 2);
}

#[test]
fn a_fallible_result_casts_as_its_value() {
    assert!(codes("fn f() int! { return 3 }", "let v = f() as u8").is_empty());
}

#[test]
fn a_wrapped_trait_object_can_be_upcast() {
    let items = format!(
        "{ITEMS}\n@tier(low)\nfn widen(x: Unique<dyn Shape>) Unique<dyn Named> {{ return x as Unique<dyn Named> }}"
    );
    assert!(codes(&items, "").is_empty(), "{:?}", codes(&items, ""));
}

#[test]
fn a_cast_of_something_already_wrong_is_not_reported_again() {
    assert_eq!(codes("", "let v = nope as bool"), vec!["NAME-001"]);
}

#[test]
fn one_cast_in_a_default_method_is_one_error() {
    let items = "
trait T {
    fn bad(self) int { return true as double as int }
}
struct A { }
struct B { }
impl T for A { }
impl T for B { }
";
    assert_eq!(codes(items, ""), vec!["TYPE-159"]);
}

// -- What the casts give at run time ------------------------------

#[test]
fn the_fixtures_of_legal_casts_run() {
    runs(include_str!("../../../tests/fixtures/ok_casts_isolated.ubl"));
    runs(include_str!("../../../tests/fixtures/ok_casts_combined.ubl"));
}

#[test]
fn a_cast_to_an_alias_or_an_optional_converts_the_value() {
    // The interpreter reads the target from the source text, so both have to be
    // looked through: neither used to change the value at all.
    runs(
        "type Id = int
type Letter = char
type Chain = Id
fn main() void {
    let a = 2.5 as Id
    assert(a == 2, \"an alias\")
    assert(2.5 as Chain == 2, \"an alias of an alias\")
    assert(66u8 as Letter == 'B', \"an alias of char\")
    let b = 2.5 as int?
    assert(b as string == \"2\", \"an optional target\")
    let c = 65u8 as char?
    assert(c as string == \"A\", \"a char through an optional\")
    let d = null as Id?
    assert(d as string == \"null\", \"null stays null\")
}
",
    );
}

#[test]
fn a_task_casts_as_the_program_that_spawned_it_does() {
    // A worker builds its own interpreter, which has to know the aliases too.
    runs(
        "type Id = int
async fn whole(x: double) Task<int> {
    return x as Id
}
fn main() void {
    assert(Task.spawn(whole(2.5)).join() == 2, \"converted in the task\")
}
",
    );
}
