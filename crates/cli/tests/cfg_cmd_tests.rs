//! End-to-end CLI tests for `@cfg`, `--check-cfg`, `--profile`, `--feature`, and `--target`.

use assert_cmd::Command;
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
fn check_cfg_and_profile_flags_control_run_and_check() {
    let f = ubl(r#"
@cfg(feature.extra)
@cfg(build.profile == "shipping")
@cfg(not(build.debug_assertions))
fn answer() int { return 42 }

@cfg(build.profile == "debug")
fn answer() int { return 7 }

fn main() void {
    println(answer())
}
"#);
    ubel()
        .args(["run"])
        .arg(f.path())
        .args(["--check-cfg", "feature=extra", "--profile", "shipping", "--feature", "extra"])
        .assert()
        .success()
        .stdout(contains("42"));
}

#[test]
fn undeclared_custom_cfg_is_a_hard_error() {
    let f = ubl(r#"
@cfg(unknown_flag)
fn dead() void { }

fn main() void { }
"#);
    ubel()
        .args(["check"])
        .arg(f.path())
        .assert()
        .code(1)
        .stderr(contains("CFG-003"));
}

#[test]
fn non_host_target_is_rejected_with_cfg_005() {
    let f = ubl("fn main() void { }\n");
    ubel()
        .args(["check"])
        .arg(f.path())
        .args(["--target", "riscv64-unknown-none-elf"])
        .assert()
        .code(2)
        .stderr(contains("CFG-005"));
}

#[test]
fn entry_package_cfg_false_fails_with_cfg_006() {
    let f = ubl("@cfg(false)\npackage app\nfn main() void { }\n");
    ubel()
        .args(["check"])
        .arg(f.path())
        .assert()
        .code(1)
        .stderr(contains("CFG-006"));
}

#[test]
fn features_comma_list_and_cfg_key_value_work() {
    let f = ubl(r#"
@cfg(all(feature.a, feature.b, mode != "slow"))
fn ok_fn() int { return 9 }

fn main() void {
    println(ok_fn())
}
"#);
    ubel()
        .args(["run"])
        .arg(f.path())
        .args([
            "--check-cfg", "feature=a,b",
            "--check-cfg", "mode=fast,slow",
            "--features", "a,b",
            "--cfg", "mode=fast",
        ])
        .assert()
        .success()
        .stdout(contains("9"));
}
