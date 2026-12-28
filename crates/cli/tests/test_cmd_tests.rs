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
fn test_runs_all_std_test_assertions_and_passes() {
    let src = r#"
from std.test summon [assert_eq, assert_ne, assert_true, assert_false, assert_null, assert_not_null, assert_almost_eq, assert_contains]

@test
fn assertions_work() void {
    assert_eq(2 + 2, 4)
    assert_ne(2 + 2, 5)
    assert_true(true)
    assert_false(false)
    assert_null(null)
    assert_not_null(42)
    assert_almost_eq(0.1 + 0.2, 0.3, 0.000001)
    assert_contains("ubel stratum", "stratum")
    assert_contains([1, 2, 3], 2)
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
    assert_true(true)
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
    assert_eq(COUNTER, 1)
}

@test
fn second_sees_fresh_counter() void {
    assert_eq(COUNTER, 0)
    COUNTER += 1
    assert_eq(COUNTER, 1)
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
    assert_eq(1, 1)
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
async fn compute() int {
    return 42
}

@test
async fn async_test_passes() void {
    let value = await compute()
    assert_eq(value, 42)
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
    assert_true(true)
}

@test
fn alpha_two() void {
    assert_true(true)
}

@test(ignore)
fn beta() void {
    assert_true(true)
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
fn test_discovers_across_multiple_explicit_files() {
    let a = ubl("@test\nfn from_a() void { assert_eq(1, 1) }\n");
    let b = ubl("@test\nfn from_b() void { assert_eq(2, 2) }\n");
    ubel()
        .arg("test").arg(a.path()).arg(b.path())
        .assert()
        .success()
        .stdout(contains("from_a ... ok"))
        .stdout(contains("from_b ... ok"))
        .stdout(contains("2 passed; 0 failed; 0 ignored"));
}
