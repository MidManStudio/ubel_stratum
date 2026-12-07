//! The step 6 demo (docs/FFI_DESIGN.md): `engine/world_lifecycle.ubl`, which `scripts/run_engine_demo.sh` links against
//! the real mid-ecs static library on a runner (.github/workflows/ubel-engine-demo.yml). No engine is needed here, so
//! this pins what can be checked without one: the IR the demo makes for the engine's signatures, the order of its
//! `@link` lines, that it checks the world it is given for NULL, that every line it prints has its expected line, and
//! that the script is valid bash. A change to the compiler that breaks the demo shows up in `cargo test`, not on the
//! first run of the workflow.

use std::process::Command;

use ubel_llvm::driver::link_libs;
use ubel_llvm::target::Target;

const DEMO: &str = include_str!("../engine/world_lifecycle.ubl");
const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/run_engine_demo.sh");

const T32: Target = Target { ptr_bits: 32, long_bits: 32 };
const T64: Target = Target { ptr_bits: 64, long_bits: 64 };

fn ir_for(target: &Target) -> String {
    ubel_llvm::compile_for(DEMO, target).unwrap_or_else(|e| panic!("the demo should compile: {e}"))
}

#[test]
fn the_demo_declares_what_the_engine_exports_with_the_widths_of_its_types() {
    let ir = ir_for(&T64);
    for line in [
        "declare i64 @mid_ecs_world_new()",
        "declare void @mid_ecs_world_free(i64)",
        "declare i64 @mid_ecs_world_spawn(i64)",
        "declare i32 @mid_ecs_world_despawn(i64, i64)",
        "declare zeroext i1 @mid_ecs_world_is_alive(i64, i64)",
        "declare i64 @mid_ecs_world_entity_count(i64)",
        "declare i32 @mid_ecs_world_change_tick(i64)",
        "declare i32 @mid_ecs_world_increment_change_tick(i64)",
    ] {
        assert!(ir.contains(line), "missing `{line}` in:\n{ir}");
    }
}

#[test]
fn the_demo_links_the_engine_then_the_rust_system_libraries_in_that_order() {
    // A static library is searched when it is met: the engine first, then what it needs.
    let ir = ir_for(&T64);
    assert_eq!(link_libs(&ir), ["mid_ecs", "gcc_s", "util", "rt", "pthread", "dl"]);
}

#[test]
fn at_32_bits_a_world_is_a_32_bit_handle_and_a_count_a_32_bit_size_but_an_entity_stays_64_bits() {
    let ir = ir_for(&T32);
    for line in [
        "declare i32 @mid_ecs_world_new()",
        "declare void @mid_ecs_world_free(i32)",
        "declare i64 @mid_ecs_world_spawn(i32)",
        "declare i32 @mid_ecs_world_entity_count(i32)",
        "declare zeroext i1 @mid_ecs_world_is_alive(i32, i64)",
    ] {
        assert!(ir.contains(line), "missing `{line}` in:\n{ir}");
    }
}

#[test]
fn the_world_the_engine_gives_back_is_checked_for_null() {
    let ir = ir_for(&T64);
    assert_eq!(
        ir.matches("the extern fn `mid_ecs_world_new` returned NULL, but its result type `World` is not optional").count(),
        1,
        "{ir}"
    );
}

#[test]
fn every_line_the_demo_prints_has_an_expected_line() {
    let printed = DEMO.lines().filter(|l| l.trim_start().starts_with("println(")).count();
    let expected = DEMO.lines().filter(|l| l.starts_with("// out: ")).count();
    assert!(expected > 0);
    assert_eq!(printed, expected, "the demo prints {printed} lines and says it prints {expected}");
}

#[test]
fn every_link_line_is_alone_on_its_line_in_the_form_the_script_reads() {
    let links: Vec<&str> = DEMO.lines().filter(|l| l.contains("@link(")).filter(|l| !l.starts_with("//")).collect();
    assert_eq!(links.len(), 6, "{links:?}");
    for l in links {
        assert!(l.starts_with("@link(\"") && l.ends_with("\")"), "the script reads `@link(\"name\")` alone on a line: `{l}`");
    }
}

#[test]
fn the_script_is_valid_bash() {
    let out = match Command::new("bash").arg("-n").arg(SCRIPT).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skipped: no bash ({e})");
            return;
        }
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}
