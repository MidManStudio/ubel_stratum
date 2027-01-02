//! End-to-end tests for struct field default values (`n: u32 = 5u32`).

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::builtins::global::io;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::modules::{check_project, compile_project, MemorySources};

fn run_project_output(files: &[(&str, &str)], entry: &str) -> Result<String, String> {
    let arena = AstArena::new();
    let project = compile_project(&arena, entry, &MemorySources::new(files));
    if !project.report.is_clean() {
        return Err(project.report.render());
    }
    let checked = project.checked.expect("clean project has checked AST");
    io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(checked.sema.int_literal_types);
    interp.set_trait_call_sites(checked.sema.trait_call_sites);
    let res = interp.run_program(&checked.program);
    let out = io::take_captured_output();
    res.map(|()| out)
}

#[test]
fn struct_defaults_apply_when_omitted_and_allow_overrides() {
    let src = r#"
struct Config {
    host: string = "localhost"
    port: u32 = 8080u32
    label: string
}

fn main() void {
    let a = Config { label = "default" }
    let b = Config { label = "custom", port = 3000u32 }
    println(a.host)
    println(a.port)
    println(b.port)
}
"#;
    let out = run_project_output(&[("main.ubl", src)], "main.ubl").expect("should run");
    assert_eq!(out.trim(), "localhost\n8080\n3000");
}

#[test]
fn struct_default_expression_evaluates_per_construction_site() {
    let src = r#"
static COUNTER: int = 0

fn next_id() int {
    COUNTER = COUNTER + 1
    return COUNTER
}

struct Item {
    id: int = next_id()
    tag: string = "item"
}

fn main() void {
    let a = Item {}
    let b = Item {}
    let c = Item { id = 99 }
    println(a.id)
    println(b.id)
    println(c.id)
}
"#;
    let out = run_project_output(&[("main.ubl", src)], "main.ubl").expect("should run");
    assert_eq!(out.trim(), "1\n2\n99");
}

#[test]
fn struct_default_does_not_capture_caller_locals() {
    let src = r#"
const BASE: int = 10

struct Boxed {
    value: int = BASE + 5
}

fn main() void {
    let BASE = 999
    let b = Boxed {}
    println(b.value)
}
"#;
    let out = run_project_output(&[("main.ubl", src)], "main.ubl").expect("should run");
    assert_eq!(out.trim(), "15");
}

#[test]
fn struct_defaults_work_across_summoned_modules() {
    let vec_src = r#"
package math.vec2

pub struct Vec2 {
    pub x: int = 3
    pub y: int = 4
}
"#;
    let main_src = r#"
from math.vec2 summon [Vec2]

fn main() void {
    let v = Vec2 {}
    let w = Vec2 { x = 10 }
    println(v.x + v.y + w.x + w.y)
}
"#;
    let out = run_project_output(&[("main.ubl", main_src), ("math/vec2.ubl", vec_src)], "main.ubl")
        .expect("should run");
    assert_eq!(out.trim(), "21");
}

#[test]
fn missing_required_field_reports_type_158() {
    let src = r#"
struct User {
    name: string
    role: string = "member"
}

fn main() void {
    let u = User {}
}
"#;
    let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", src)]));
    assert!(!report.is_clean());
    assert!(
        report.diagnostics.iter().any(|d| d.code == "TYPE-158"),
        "expected TYPE-158, got:\n{}",
        report.render()
    );
}

#[test]
fn enum_variant_field_default_reports_parse_004() {
    let src = r#"
enum Packet {
    Data { size: int = 0 }
}

fn main() void {}
"#;
    let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", src)]));
    assert!(!report.is_clean());
    assert!(
        report.diagnostics.iter().any(|d| d.code == "PARSE-004"),
        "expected PARSE-004, got:\n{}",
        report.render()
    );
}

#[test]
fn struct_default_type_mismatch_reports_type_101() {
    let src = r#"
struct Bad {
    count: int = "nope"
}

fn main() void {
    let b = Bad {}
}
"#;
    let report = check_project("main.ubl", &MemorySources::new(&[("main.ubl", src)]));
    assert!(!report.is_clean());
    assert!(
        report.diagnostics.iter().any(|d| d.code == "TYPE-101"),
        "expected TYPE-101, got:\n{}",
        report.render()
    );
}

#[test]
fn recursive_struct_default_hits_recursion_limit_gracefully() {
    let src = r#"
struct Loop {
    x: int = Loop {}.x
}

fn main() void {
    let l = Loop {}
}
"#;
    let err = run_project_output(&[("main.ubl", src)], "main.ubl").expect_err("should hit guard");
    assert!(err.contains("recursion limit"), "unexpected error: {err}");
}
