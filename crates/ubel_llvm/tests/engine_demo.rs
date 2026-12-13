//! The step 6 demo (docs/FFI_DESIGN.md): `engine/world_lifecycle.ubl`, which `scripts/run_engine_demo.sh` links against
//! the real mid-ecs static library on a runner (.github/workflows/ubel-engine-demo.yml). No engine is needed here, so
//! this pins what can be checked without one: the IR the demo makes for the engine's signatures, the order of its
//! `@link` lines, that it checks the world it is given for NULL, that the pointers it passes (a buffer, an out-pointer,
//! NULL) are plain integers of the pointer width and never trapped, that every line it prints has its expected line, and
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
        "declare i32 @mid_ecs_world_set_parent(i64, i64, i64)",
    ] {
        assert!(ir.contains(line), "missing `{line}` in:\n{ir}");
    }
}

#[test]
fn a_buffer_and_an_out_pointer_are_integers_of_the_pointer_width_and_a_capacity_a_size() {
    // `children(world, parent, out_buf: *mut u64, out_buf_capacity: usize)` and `parent(world, child, out_parent: *mut u64)`.
    let wide = ir_for(&T64);
    assert!(wide.contains("declare i32 @mid_ecs_world_children(i64, i64, i64, i64)"), "{wide}");
    assert!(wide.contains("declare i32 @mid_ecs_world_parent(i64, i64, i64)"), "{wide}");
    let narrow = ir_for(&T32);
    assert!(narrow.contains("declare i32 @mid_ecs_world_children(i32, i64, i32, i32)"), "world, entity, pointer, size: {narrow}");
    assert!(narrow.contains("declare i32 @mid_ecs_world_parent(i32, i64, i32)"), "world, entity, pointer: {narrow}");
    assert!(narrow.contains("declare i32 @mid_ecs_world_set_parent(i32, i64, i64)"), "two entities stay 64 bits: {narrow}");
}

#[test]
fn the_buffer_the_engine_fills_comes_from_the_list_and_null_is_not_trapped() {
    for target in [&T64, &T32] {
        let ir = ir_for(target);
        // `ids.as_ptr()` in `list_children` and `out.as_ptr()` in `parent_of`, the two LOW wrappers that take a list
        // (D31: a Ptr exists only in LOW): one `ptrtoint` of a list array each.
        assert_eq!(ir.matches("= ptrtoint ptr %").count(), 2, "{ir}");
        // `0 as Ptr<u64>` is NULL, which the engine accepts: only the world is checked.
        assert!(!ir.contains("the integer cast to an extern type was 0"), "{ir}");
        assert_eq!(ir.matches("returned NULL").count(), 1, "{ir}");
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

// -- The script itself, with a fake cargo and a fake ubel ------------------------------------------------------------------
//
// The first run on a runner failed in the script, not in the engine: the runner sets CARGO_TERM_COLOR=always, an escape
// code landed after `-lc` in rustc's note, and the script reported the library "c" as not declared. Nothing in these
// tests could have shown that, because they never ran the script. So they run it here, with a `cargo` that prints rustc's
// note the way a runner does and a `ubel` whose program prints the demo's `// out:` lines.

#[cfg(target_os = "linux")]
mod script {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{DEMO, SCRIPT};

    const DEMO_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/engine/world_lifecycle.ubl");
    const ESC: &str = "\u{1b}";
    const LIBS: &str = "-lgcc_s -lutil -lrt -lpthread -lm -ldl -lc";

    const FAKE_CARGO: &str = "#!/bin/sh\n\
        td=\"\"\n\
        while [ $# -gt 0 ]; do\n\
          if [ \"$1\" = \"--target-dir\" ]; then td=\"$2\"; fi\n\
          shift\n\
        done\n\
        mkdir -p \"$td/release\"\n\
        printf '%s' \"${CARGO_TERM_COLOR:-unset}\" > \"$td/seen_color\"\n\
        if [ -f \"@@DIR@@/engine_fails\" ]; then echo \"error: the engine did not build\" >&2; exit 101; fi\n\
        printf 'archive' > \"$td/release/libmid_ecs.a\"\n\
        cat \"@@DIR@@/note.txt\" >&2\n";

    const FAKE_UBEL: &str = "#!/bin/sh\n\
        if [ \"$1\" = \"--version\" ]; then echo \"ubel 0.0.0 (test double)\"; exit 0; fi\n\
        out=\"\"\n\
        while [ $# -gt 0 ]; do\n\
          if [ \"$1\" = \"-o\" ]; then out=\"$2\"; fi\n\
          shift\n\
        done\n\
        printf '#!/bin/sh\\ncat \"@@DIR@@/program_output.txt\"\\n' > \"$out\"\n\
        chmod +x \"$out\"\n";

    struct Run {
        status: Option<i32>,
        text: String,
        color_seen: String,
        dir: PathBuf,
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body.replace("@@DIR@@", &dir.display().to_string())).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Run the script against a fake engine. `note` is the line the fake cargo prints to stderr; `edit` changes one
    /// line of what the fake program prints. None when there is no bash.
    fn run(case: &str, note: &str, engine_fails: bool, edit: Option<(&str, &str)>) -> Option<Run> {
        let dir = std::env::temp_dir().join(format!("ubel-engine-script-{}-{case}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("engine/crates/mid-ecs")).unwrap();
        fs::write(dir.join("engine/crates/mid-ecs/Cargo.toml"), "").unwrap();
        fs::write(dir.join("note.txt"), format!("{note}\n")).unwrap();
        if engine_fails {
            fs::write(dir.join("engine_fails"), "").unwrap();
        }
        let mut expected: String = DEMO.lines().filter_map(|l| l.strip_prefix("// out: ")).map(|l| format!("{l}\n")).collect();
        if let Some((from, to)) = edit {
            assert!(expected.contains(from), "no `{from}` in the expected lines");
            expected = expected.replacen(from, to, 1);
        }
        fs::write(dir.join("program_output.txt"), expected).unwrap();
        let cargo = write_script(&dir, "fake_cargo.sh", FAKE_CARGO);
        let ubel = write_script(&dir, "fake_ubel.sh", FAKE_UBEL);
        let out = match Command::new("bash")
            .arg(SCRIPT)
            .arg("--engine")
            .arg(dir.join("engine"))
            .arg("--ubel")
            .arg(&ubel)
            .arg("--demo")
            .arg(DEMO_PATH)
            .env("CARGO", &cargo)
            .env("OUT_DIR", dir.join("out"))
            .env("CARGO_TERM_COLOR", "always")
            .env_remove("CLANG")
            .env_remove("ENGINE_DIR")
            .output()
        {
            Ok(o) => o,
            Err(e) => {
                eprintln!("skipped: no bash ({e})");
                let _ = fs::remove_dir_all(&dir);
                return None;
            }
        };
        let color_seen = fs::read_to_string(dir.join("out/engine-target/seen_color")).unwrap_or_default();
        Some(Run {
            status: out.status.code(),
            text: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
            color_seen,
            dir,
        })
    }

    fn note(libs: &str) -> String {
        format!("note: native-static-libs: {libs}")
    }

    #[test]
    fn a_plain_note_passes_and_cargo_is_told_not_to_colour() {
        let Some(r) = run("plain", &note(LIBS), false, None) else { return };
        assert_eq!(r.status, Some(0), "{}", r.text);
        assert!(r.text.contains("**Passed**"), "{}", r.text);
        // The test sets CARGO_TERM_COLOR=always, as a runner does; the script must not pass it on.
        assert_eq!(r.color_seen, "never");
    }

    #[test]
    fn a_note_with_colour_codes_passes() {
        // What a runner printed: escape codes around the note, one of them right after the last library.
        let coloured = format!("{ESC}[1m{ESC}[92mnote{ESC}[0m{ESC}[1m: native-static-libs: {LIBS}{ESC}[0m");
        let Some(r) = run("colour", &coloured, false, None) else { return };
        assert_eq!(r.status, Some(0), "{}", r.text);
        assert!(!r.text.contains("does not declare"), "{}", r.text);
    }

    #[test]
    fn a_library_the_demo_does_not_declare_is_named() {
        let Some(r) = run("extra", &note(&format!("{LIBS} -lfoo")), false, None) else { return };
        assert_eq!(r.status, Some(1), "{}", r.text);
        assert!(r.text.contains("does not declare the library \"foo\""), "{}", r.text);
        assert!(r.text.contains("**Failed**"), "{}", r.text);
    }

    #[test]
    fn something_that_is_not_a_library_fails() {
        let Some(r) = run("framework", &note(&format!("{LIBS} -framework CoreFoundation")), false, None) else { return };
        assert_eq!(r.status, Some(1), "{}", r.text);
        assert!(r.text.contains("that are not -l libraries"), "{}", r.text);
    }

    #[test]
    fn a_missing_note_fails() {
        let Some(r) = run("nonote", "", false, None) else { return };
        assert_eq!(r.status, Some(1), "{}", r.text);
        assert!(r.text.contains("rustc printed no native-static-libs line"), "{}", r.text);
    }

    #[test]
    fn an_engine_that_does_not_build_fails_with_the_end_of_its_log() {
        let Some(r) = run("nobuild", &note(LIBS), true, None) else { return };
        assert_eq!(r.status, Some(1), "{}", r.text);
        assert!(r.text.contains("the engine build failed (exit 101)"), "{}", r.text);
        assert!(r.text.contains("the engine did not build"), "{}", r.text);
    }

    #[test]
    fn a_different_output_fails_with_a_diff() {
        let Some(r) = run("diff", &note(LIBS), false, Some(("despawn b again: -2", "despawn b again: -3"))) else { return };
        assert_eq!(r.status, Some(1), "{}", r.text);
        assert!(r.text.contains("output differs"), "{}", r.text);
        assert!(r.text.contains("-despawn b again: -2") && r.text.contains("+despawn b again: -3"), "{}", r.text);
    }

    #[test]
    fn no_engine_is_a_start_up_error() {
        let out = match Command::new("bash").arg(SCRIPT).env_remove("ENGINE_DIR").output() {
            Ok(o) => o,
            Err(_) => return,
        };
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("no engine checkout"));
    }
}
