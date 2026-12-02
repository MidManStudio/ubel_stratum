//! D15 (docs/FFI_DESIGN.md): the types an extern signature may spell. Integers are spelled by width, because
//! Ubel's `int` is 64-bit and a C `int` is 32-bit; the names that could mean either are refused with the spelling
//! to write instead. `float` and `double` mean what they mean in C and stay allowed, `f32`/`f64` too.

use ubel_stratum_rd::{check_source, Stage};

fn codes(source: &str) -> (Stage, Vec<&'static str>) {
    let report = check_source(source);
    let codes = report.diagnostics.iter().map(|d| d.code).collect();
    (report.stage, codes)
}

fn with_main(decl: &str) -> String {
    format!("{decl}\n\nfn main() void {{\n    println(1)\n}}\n")
}

#[test]
fn every_width_explicit_spelling_is_accepted() {
    let decl = "extern fn all(a: i8, b: i16, c: i32, d: i64, e: u8, f: u16, g: u32, h: u64, i: f32, j: f64, k: bool) void";
    let (stage, codes) = codes(&with_main(decl));
    assert!(matches!(stage, Stage::Clean), "{:?} {:?}", stage, codes);
}

#[test]
fn float_and_double_are_accepted_as_well() {
    let decl = "extern fn cbrt(x: double) double\nextern fn sqrtf(x: float) float";
    let (stage, codes) = codes(&with_main(decl));
    assert!(matches!(stage, Stage::Clean), "{:?} {:?}", stage, codes);
}

#[test]
fn usize_and_isize_are_left_to_the_native_backend() {
    // They become pointer-width in step 4; until then the emitter refuses them, the front end does not.
    let (stage, codes) = codes(&with_main("extern fn sizes(a: usize, b: isize) usize"));
    assert!(matches!(stage, Stage::Clean), "{:?} {:?}", stage, codes);
}

/// The one diagnostic of an extern declaration with `ty` as its only parameter type.
fn refusal_of(ty: &str) -> (Stage, Vec<String>, Option<String>) {
    let report = check_source(&with_main(&format!("extern fn f(x: {ty}) i32")));
    let msgs = report.diagnostics.iter().map(|d| d.message.clone()).collect();
    let hint = report.diagnostics.first().and_then(|d| d.suggestion.clone());
    (report.stage, msgs, hint)
}

#[test]
fn the_ambiguous_integer_names_are_refused_with_the_spelling_to_write() {
    let cases = [
        ("int", "`i64` (Ubel's int) or `i32` (a C int)"),
        ("long", "`i64`"),
        ("uint", "`u32` or `u64`"),
        ("ulong", "`u64`"),
        ("short", "`i16`"),
        ("ushort", "`u16`"),
        ("byte", "`i8` or `u8`"),
        ("ubyte", "`u8`"),
    ];
    for (ty, write) in cases {
        let (stage, msgs, hint) = refusal_of(ty);
        assert!(matches!(stage, Stage::Parse), "`{ty}`: {:?}", stage);
        assert_eq!(msgs.len(), 1, "`{ty}` is refused once: {:?}", msgs);
        assert!(msgs[0].contains(&format!("`{ty}` in an extern signature")), "`{ty}`: {}", msgs[0]);
        let hint = hint.unwrap_or_default();
        assert!(hint.contains(write), "`{ty}` suggests {write}: {hint}");
    }
}

#[test]
fn the_result_type_is_checked_too() {
    let report = check_source(&with_main("extern fn f(x: i32) int"));
    assert!(matches!(report.stage, Stage::Parse));
    assert_eq!(report.diagnostics.len(), 1);
    assert!(report.diagnostics[0].message.contains("`int` in an extern signature"));
}

#[test]
fn a_refused_name_does_not_cascade() {
    // Two refused names are two diagnostics, one each, and the declaration after them still parses.
    let src = with_main("extern fn f(a: int, b: ulong) i32\nextern fn g(x: i64) i64");
    let report = check_source(&src);
    assert!(matches!(report.stage, Stage::Parse));
    assert_eq!(report.diagnostics.len(), 2, "{:?}", report.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
}

#[test]
fn ordinary_functions_keep_every_name() {
    let src = "fn plain(a: int, b: ulong, c: byte, d: short) long {\n    return 1\n}\n\nfn main() void {\n    println(plain(1, 2, 3, 4))\n}\n";
    let (stage, codes) = codes(src);
    assert!(matches!(stage, Stage::Clean), "{:?} {:?}", stage, codes);
}

#[test]
fn a_discard_parameter_is_checked_too() {
    let report = check_source(&with_main("extern fn f(_: int) i32"));
    assert!(matches!(report.stage, Stage::Parse));
    assert!(report.diagnostics.iter().any(|d| d.message.contains("`int` in an extern signature")));
}
