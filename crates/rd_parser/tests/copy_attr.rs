//! `@copy` validation (D32.2, slice S2a; provisional, docs/LOW_DESIGN.md): a struct marked `@copy` is copied instead of
//! moved, which is only sound when every field is itself Copy, as in Rust. MOVE-002 is reported once per field that is
//! not. What is allowed is pinned as hard as what is refused: numbers, `bool`, `char`, shared references, `Ptr<T>`,
//! other `@copy` structs, and tuples, arrays and optionals of those. A struct without `@copy` is never looked at.

use ubel_stratum_rd::check_source;

const MAIN: &str = "\nfn main() void {\n    println(1)\n}\n";

fn codes(declarations: &str) -> Vec<&'static str> {
    check_source(&format!("{declarations}{MAIN}")).diagnostics.iter().map(|d| d.code).collect()
}

fn messages(declarations: &str) -> Vec<String> {
    check_source(&format!("{declarations}{MAIN}")).diagnostics.iter().map(|d| d.message.clone()).collect()
}

// -- What a @copy struct may hold ----------------------------------------------------------------------------------------

#[test]
fn numbers_bool_and_char_are_copy() {
    let src = "@copy\nstruct V {\n    a: int\n    b: float\n    c: bool\n    d: char\n    e: u8\n    f: i64\n    g: f64\n    h: usize\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn a_copy_struct_may_hold_another_copy_struct() {
    let src = "@copy\nstruct P {\n    x: int\n}\n\n@copy\nstruct Seg {\n    a: P\n    b: P\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn a_shared_reference_is_copy() {
    let src = "struct P {\n    x: int\n}\n\n@copy\nedge struct Holder [lifetime L] {\n    r: &L P\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn a_raw_pointer_is_copy() {
    let src = "@copy\nstruct Raw {\n    p: Ptr<u8>\n    n: usize\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn tuples_arrays_and_optionals_of_copy_things_are_copy() {
    let src = "@copy\nstruct Mix {\n    pair: (int, bool)\n    grid: [4]int\n    maybe: int?\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

// -- What it may not ------------------------------------------------------------------------------------------------------

#[test]
fn a_string_field_is_refused() {
    let src = "@copy\nstruct Tag {\n    id: int\n    label: string\n}\n";
    assert_eq!(codes(src), vec!["MOVE-002"]);
    assert_eq!(
        messages(src),
        vec!["`@copy` struct `Tag` has field `label` that is not Copy: `string` is not Copy (as Rust's `String`)".to_string()]
    );
}

#[test]
fn a_list_field_is_refused() {
    let src = "@copy\nstruct Bag {\n    items: List<int>\n}\n";
    assert_eq!(codes(src), vec!["MOVE-002"]);
}

#[test]
fn a_unique_field_is_refused() {
    let src = "@copy\nstruct Owner {\n    p: Unique<int>\n}\n";
    assert!(codes(src).contains(&"MOVE-002"), "{:?}", codes(src));
}

#[test]
fn an_enum_field_is_refused() {
    let src = "enum Color {\n    Red\n    Green\n}\n\n@copy\nstruct Paint {\n    c: Color\n}\n";
    assert_eq!(codes(src), vec!["MOVE-002"]);
}

#[test]
fn a_field_of_a_struct_that_is_not_copy_is_refused_until_that_struct_is_marked() {
    let plain = "struct P {\n    x: int\n}\n\n@copy\nstruct Seg {\n    a: P\n}\n";
    assert_eq!(codes(plain), vec!["MOVE-002"]);
    let marked = "@copy\nstruct P {\n    x: int\n}\n\n@copy\nstruct Seg {\n    a: P\n}\n";
    assert_eq!(codes(marked), Vec::<&str>::new());
}

#[test]
fn a_mutable_reference_field_is_refused() {
    let src = "struct P {\n    x: int\n}\n\n@copy\nedge struct Holder [lifetime L] {\n    r: &mut L P\n}\n";
    assert!(codes(src).contains(&"MOVE-002"), "{:?}", codes(src));
}

#[test]
fn an_optional_or_array_of_something_that_is_not_copy_is_refused() {
    assert_eq!(codes("@copy\nstruct A {\n    s: string?\n}\n"), vec!["MOVE-002"]);
    assert_eq!(codes("@copy\nstruct B {\n    xs: [2]string\n}\n"), vec!["MOVE-002"]);
    assert_eq!(codes("@copy\nstruct C {\n    t: (int, string)\n}\n"), vec!["MOVE-002"]);
}

#[test]
fn every_bad_field_is_reported_once() {
    let src = "@copy\nstruct Bad {\n    a: string\n    ok: int\n    b: List<int>\n}\n";
    assert_eq!(codes(src), vec!["MOVE-002", "MOVE-002"]);
}

#[test]
fn the_diagnostic_points_at_the_field() {
    let src = format!("@copy\nstruct Tag {{\n    id: int\n    label: string\n}}{MAIN}");
    let report = check_source(&src);
    let d = &report.diagnostics[0];
    assert_eq!(d.code, "MOVE-002");
    assert_eq!(d.primary_span.line as usize, 4, "the line of `label: string`");
    assert_eq!(d.primary_span.column as usize, 5, "the start of the field, not of its type");
}

// -- What is left alone ---------------------------------------------------------------------------------------------------

#[test]
fn a_struct_that_is_not_marked_is_never_looked_at() {
    let src = "struct Tag {\n    id: int\n    label: string\n    items: List<int>\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn another_attribute_does_not_make_a_struct_copy() {
    let src = "@doc(\"a tag\")\nstruct Tag {\n    label: string\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}
