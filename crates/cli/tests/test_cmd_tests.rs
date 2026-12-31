// crates/cli/tests/test_cmd_tests.rs
//! End-to-end tests for `ubel test` (TB1 MVP).

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use std::io::Write;
use tempfile::NamedTempFile;

fn ubl(source: &str) -> NamedTempFile {
    let mut f = tempfile::Builder::new().suffix(".ubl").tempfile().unwrap();
    f.write_all(source.as_bytes()).unwrap();
    f
}

fn ubel() -> Command {
    Command::cargo_bin("ubel").unwrap()
}

#[test]
fn test_runs_all_assert_namespace_assertions_and_passes() {
    let src = r#"
@test
fn assertions_work() void {
    assert.eq(2 + 2, 4)
    assert.ne(2 + 2, 5)
    assert.true(true)
    assert.false(false)
    assert.null(null)
    assert.not_null(42)
    assert.almost_eq(0.1 + 0.2, 0.3, 0.000001)
    assert.contains("ubel stratum", "stratum")
    assert.contains([1, 2, 3], 2)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("test").arg(f.path())
        .assert()
        .success()
        .stdout(contains("assertions_work ... ok"))
        .stdout(contains("1 passed; 0 failed; 0 ignored"));
}

#[test]
fn test_supports_ignore_and_should_panic() {
    let src = r#"
@test(ignore)
fn skipped() void {
    panic("must not run")
}

@test(should_panic)
fn expected_boom() void {
    panic("boom")
}

@test(should_panic)
fn missed_boom() void {
    assert.true(true)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("test").arg(f.path())
        .assert()
        .code(1)
        .stdout(contains("skipped ... ignored"))
        .stdout(contains("expected_boom ... ok"))
        .stdout(contains("missed_boom ... FAILED"))
        .stderr(contains("expected panic"))
        .stdout(contains("1 passed; 1 failed; 1 ignored"));
}

#[test]
fn test_isolates_statics_with_fresh_interpreter_per_test() {
    let src = r#"
static COUNTER: int = 0

@test
fn first_bumps_counter() void {
    COUNTER += 1
    assert.eq(COUNTER, 1)
}

@test
fn second_sees_fresh_counter() void {
    assert.eq(COUNTER, 0)
    COUNTER += 1
    assert.eq(COUNTER, 1)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("test").arg(f.path())
        .assert()
        .success()
        .stdout(contains("2 passed; 0 failed; 0 ignored"));
}

#[test]
fn test_ignores_main_with_warning_while_check_stays_quiet() {
    let src = r#"
fn main() void {
    panic("main must not run under ubel test")
}

@test
fn passes_without_main() void {
    assert.eq(1, 1)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("test").arg(f.path())
        .assert()
        .success()
        .stderr(contains("ignores"))
        .stdout(contains("passes_without_main ... ok"));

    ubel()
        .arg("check").arg(f.path())
        .assert()
        .success()
        .stderr(contains("ignores").not());
}

#[test]
fn test_awaits_async_test_functions() {
    let src = r#"
async fn compute() Task<int> {
    return 42
}

@test
async fn async_test_passes() Task<void> {
    let value = await compute()
    assert.eq(value, 42)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("test").arg(f.path()).arg("--workers").arg("2")
        .assert()
        .success()
        .stdout(contains("async_test_passes ... ok"));
}

#[test]
fn test_filter_exact_list_and_json_work() {
    let src = r#"
@test
fn alpha() void {
    assert.true(true)
}

@test
fn alpha_two() void {
    assert.true(true)
}

@test(ignore)
fn beta() void {
    assert.true(true)
}
"#;
    let f = ubl(src);

    ubel()
        .arg("test").arg(f.path()).arg("--list")
        .assert()
        .success()
        .stdout(contains("alpha"))
        .stdout(contains("alpha_two"))
        .stdout(contains("beta (ignored)"));

    ubel()
        .arg("test").arg(f.path()).arg("--filter").arg("alpha")
        .assert()
        .success()
        .stdout(contains("2 passed; 0 failed; 0 ignored"));

    ubel()
        .arg("test").arg(f.path()).arg("--exact").arg("alpha")
        .assert()
        .success()
        .stdout(contains("1 passed; 0 failed; 0 ignored"));

    ubel()
        .arg("test").arg(f.path()).arg("--exact").arg("alpha").arg("--json")
        .assert()
        .success()
        .stdout(contains("\"ok\": true"))
        .stdout(contains("\"name\": \"alpha\""))
        .stdout(contains("\"passed\": 1"));
}

#[test]
fn test_reports_test_diagnostic_codes_and_usage_errors() {
    let bad = ubl("@test\nstruct NotAFn { x: int }\n");
    ubel()
        .arg("test").arg(bad.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-001"));

    let conflict = ubl("@test\n@bench\nfn both() void {}\n");
    ubel()
        .arg("test").arg(conflict.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-002"));

    let dup = ubl("@test\n@test\nfn twice() void {}\n");
    ubel()
        .arg("test").arg(dup.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-003"));

    let unknown_arg = ubl("@test(nope)\nfn bad_arg() void {}\n");
    ubel()
        .arg("test").arg(unknown_arg.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-004"));

    let bad_sig = ubl("@test\nfn takes_arg(x: int) void {}\n");
    ubel()
        .arg("test").arg(bad_sig.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-005"));

    let ok = ubl("@test\nfn t() void {}\n");
    ubel()
        .arg("test").arg(ok.path()).arg("--workers").arg("not-a-number")
        .assert()
        .code(2);
}

#[test]
fn test_cfg_build_test_enables_helpers_under_test_and_strips_in_normal_builds() {
    let dual = ubl(r#"
@cfg(build.test)
fn test_only_helper() int {
    return 42
}

@cfg(not(build.test))
fn app_only_helper() int {
    return 7
}

@cfg(build.test)
@test
fn uses_test_helper() void {
    assert.eq(test_only_helper(), 42)
}

@cfg(not(build.test))
fn main() void {
    println(app_only_helper())
}
"#);
    ubel()
        .arg("test").arg(dual.path())
        .assert()
        .success()
        .stdout(contains("uses_test_helper ... ok"))
        .stdout(contains("1 passed; 0 failed; 0 ignored"));

    ubel()
        .arg("check").arg(dual.path())
        .assert()
        .success();

    ubel()
        .arg("run").arg(dual.path())
        .assert()
        .success()
        .stdout(contains("7"));

    let main_calls_test_helper = ubl(r#"
@cfg(build.test)
fn hidden_helper() int {
    return 1
}

fn main() void {
    println(hidden_helper())
}
"#);
    ubel()
        .arg("check").arg(main_calls_test_helper.path())
        .assert()
        .code(1)
        .stderr(contains("NAME-001"));

    let test_calls_app_helper = ubl(r#"
@cfg(not(build.test))
fn prod_only_helper() int {
    return 1
}

@test
fn broken_in_test_mode() void {
    assert.eq(prod_only_helper(), 1)
}
"#);
    ubel()
        .arg("test").arg(test_calls_app_helper.path())
        .assert()
        .code(1)
        .stderr(contains("NAME-001"));
}

#[test]
fn test_cfg_build_test_filters_struct_methods_and_compositions() {
    let src = r#"
struct Probe {
    value: int

    @cfg(build.test)
    pub fn test_sum(self) int {
        return self.value + 10
    }

    @cfg(not(build.test))
    pub fn app_sum(self) int {
        return self.value + 1
    }
}

@cfg(all(build.test, target.os = "linux"))
fn excluded_in_app() int {
    return 0
}

@cfg(any(not(build.test), target.os = "linux"))
fn kept_in_app() int {
    return 5
}

@cfg(build.test)
@test
fn struct_method_available_in_test() void {
    let p = Probe { value = 3 }
    assert.eq(p.test_sum(), 13)
}

@cfg(not(build.test))
fn main() void {
    let p = Probe { value = 3 }
    println(p.app_sum() + kept_in_app())
}
"#;
    let f = ubl(src);
    ubel()
        .arg("test").arg(f.path())
        .assert()
        .success()
        .stdout(contains("struct_method_available_in_test ... ok"));

    ubel()
        .arg("run").arg(f.path())
        .assert()
        .success()
        .stdout(contains("9"));

    let bad = ubl(r#"
struct Probe {
    value: int

    @cfg(build.test)
    pub fn test_sum(self) int {
        return self.value + 10
    }
}

fn main() void {
    let p = Probe { value = 1 }
    println(p.test_sum())
}
"#);
    ubel()
        .arg("check").arg(bad.path())
        .assert()
        .code(1);
}

#[test]
fn test_cfg_build_test_skips_disabled_import_before_loading() {
    // First verify a missing test-only import is not loaded under check or run.
    let skip_dir = tempfile::tempdir().unwrap();
    let skip_path = skip_dir.path().join("skip.ubl");
    std::fs::write(
        &skip_path,
        r#"
@cfg(build.test)
summon does_not_exist

fn main() void {
    println("clean")
}
"#,
    ).unwrap();

    ubel()
        .arg("check").arg(&skip_path)
        .assert()
        .success();

    ubel()
        .arg("run").arg(&skip_path)
        .assert()
        .success()
        .stdout(contains("clean"));

    // Verify an existing test-only import loads under ubel test and is skipped under check.
    let dir = tempfile::tempdir().unwrap();
    let app_path = dir.path().join("app.ubl");
    std::fs::write(
        dir.path().join("test_support.ubl"),
        "pub fn seed() int {
    return 99
}
",
    ).unwrap();
    std::fs::write(
        &app_path,
        r#"
@cfg(build.test)
summon test_support

@cfg(build.test)
@test
fn uses_imported_helper() void {
    assert.eq(test_support.seed(), 99)
}

fn main() void {
    println("app")
}
"#,
    ).unwrap();

    ubel()
        .arg("test").arg(&app_path)
        .assert()
        .success()
        .stdout(contains("uses_imported_helper ... ok"))
        .stdout(contains("1 passed; 0 failed; 0 ignored"));

    ubel()
        .arg("check").arg(&app_path)
        .assert()
        .success();
}

#[test]
fn test_max_steps_stops_infinite_loop_and_rejects_zero() {
    let src = "@test\nfn hangs() void {\n    loop {}\n}\n@test\nfn fast() void {\n    assert.eq(1, 1)\n}\n";
    let f = ubl(src);

    ubel()
        .arg("test").arg(f.path()).args(["--max-steps", "25"])
        .assert().code(1)
        .stdout(contains("hangs ... FAILED"))
        .stdout(contains("fast ... ok"))
        .stderr(contains("step limit exceeded"));

    ubel()
        .arg("test").arg(f.path()).args(["--max-steps", "0"])
        .assert().code(2);
}

#[test]
fn test_discovers_across_multiple_explicit_files() {
    let a = ubl("@test\nfn from_a() void { assert.eq(1, 1) }\n");
    let b = ubl("@test\nfn from_b() void { assert.eq(2, 2) }\n");
    ubel()
        .arg("test").arg(a.path()).arg(b.path())
        .assert()
        .success()
        .stdout(contains("from_a ... ok"))
        .stdout(contains("from_b ... ok"))
        .stdout(contains("2 passed; 0 failed; 0 ignored"));
}
