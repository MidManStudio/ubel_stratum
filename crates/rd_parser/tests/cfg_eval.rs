//! End-to-end `@cfg` and `@cfg_attr` evaluation tests through `rd_parser` and modules.

use ubel_stratum::ast::cfg_filter::CfgContext;
use ubel_stratum_rd::modules::{check_project_with_ctx, MemorySources};

fn host_ctx(build_test: bool) -> CfgContext {
    CfgContext::host_default(build_test)
}

#[test]
fn equals_double_equals_not_equals_and_empty_groups_evaluate() {
    let src = r#"
@cfg(all())
fn always_on() int { return 1 }

@cfg(any())
fn always_off() int { return 2 }

@cfg(build.profile == "debug")
fn is_debug() int { return 3 }

@cfg(build.profile != "release")
fn not_release() int { return 4 }

@cfg(all(not(build.test), build.debug_assertions))
fn checked_app() int { return 5 }

fn main() void {
    let x: int = always_on() + is_debug() + not_release() + checked_app()
    assert(x == 13, "cfg sum")
}
"#;
    let report = check_project_with_ctx("main.ubl", &MemorySources::new(&[("main.ubl", src)]), &host_ctx(false));
    assert!(report.is_clean(), "{}", report.render());
    assert!(report.warnings.is_empty());
}

#[test]
fn host_target_version_and_builtin_predicates_filter_items() {
    let mut ctx = host_ctx(false);
    ctx.target.os_version = Some("13.10".to_string());
    let src = format!(
        r#"
@cfg(target.os == "{}")
@cfg(target.os.family = "{}")
@cfg(target.cpu.arch == "{}")
@cfg(target.cpu.endian != "big")
@cfg(target.os.version > "13.2")
@cfg(target.os.version == "13.10.0")
@cfg(target.cpu.atomic = "ptr")
fn host_match() int {{ return 42 }}

fn main() void {{
    assert(host_match() == 42, "host match")
}}
"#,
        ctx.target.os, ctx.target.os_family, ctx.target.cpu_arch
    );
    let report = check_project_with_ctx("main.ubl", &MemorySources::new(&[("main.ubl", &src)]), &ctx);
    assert!(report.is_clean(), "{}", report.render());
}

#[test]
fn undeclared_custom_cfg_and_feature_are_hard_errors() {
    let src = r#"
@cfg(feature.editor)
fn ed() void { }

@cfg(custom.mode = "fast")
fn fast() void { }

fn main() void { }
"#;
    let report = check_project_with_ctx("main.ubl", &MemorySources::new(&[("main.ubl", src)]), &host_ctx(false));
    let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["CFG-003", "CFG-003"]);
}

#[test]
fn declared_check_cfg_and_feature_control_compilation() {
    let src = r#"
@cfg(feature = "editor")
@cfg(mode == "fast")
@cfg(level >= 2)
fn tool() int { return 7 }

fn main() void {
    assert(tool() == 7, "tool active")
}
"#;
    let mut ctx = host_ctx(false);
    ctx.schema.add_spec("feature=editor").unwrap();
    ctx.schema.add_spec("mode=fast,slow").unwrap();
    ctx.schema.add_spec("level=int").unwrap();
    ctx.enable_feature("editor").unwrap();
    ctx.enable_cfg("mode=fast").unwrap();
    ctx.enable_cfg("level=3").unwrap();

    let report = check_project_with_ctx("main.ubl", &MemorySources::new(&[("main.ubl", src)]), &ctx);
    assert!(report.is_clean(), "{}", report.render());
}

#[test]
fn recursive_cfg_attr_can_gate_items_and_emit_attributes() {
    let src = r#"
@cfg_attr(true, cfg_attr(true, cfg(false)))
fn dropped() int { return 1 }

@cfg_attr(build.profile == "debug", cfg_attr(not(build.test), doc("kept")))
fn kept() int { return 2 }

fn main() void {
    assert(kept() == 2, "kept")
}
"#;
    let report = check_project_with_ctx("main.ubl", &MemorySources::new(&[("main.ubl", src)]), &host_ctx(false));
    assert!(report.is_clean(), "{}", report.render());
}

#[test]
fn package_cfg_drops_imported_module_and_errors_on_entry() {
    let entry_false = r#"
@cfg(false)
package main

fn main() void { }
"#;
    let entry_report = check_project_with_ctx(
        "main.ubl",
        &MemorySources::new(&[("main.ubl", entry_false)]),
        &host_ctx(false),
    );
    assert_eq!(
        entry_report.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        vec!["CFG-006"]
    );

    let files = [
        ("main.ubl", "summon helper\nfn main() void { }\n"),
        ("helper.ubl", "@cfg(false)\npackage helper\npub fn h() int { return 1 }\n"),
    ];
    let dep_report = check_project_with_ctx("main.ubl", &MemorySources::new(&files), &host_ctx(false));
    assert!(dep_report.is_clean(), "dropped module should not be linked: {}", dep_report.render());
    assert!(!dep_report.linked);
}

#[test]
fn target_triple_reports_warning_without_failing_check() {
    let ctx = host_ctx(false);
    let src = format!(
        r#"
@cfg(target.triple == "{}")
fn exact() int {{ return 1 }}

fn main() void {{
    assert(exact() == 1, "exact")
}}
"#,
        ctx.target.triple
    );
    let report = check_project_with_ctx("main.ubl", &MemorySources::new(&[("main.ubl", &src)]), &ctx);
    assert!(report.is_clean(), "{}", report.render());
    assert_eq!(report.warnings.iter().map(|d| d.code).collect::<Vec<_>>(), vec!["CFG-008"]);
    assert!(report.render_warnings().contains(">>> warning[CFG-008]:"));
}
