// crates/cli/tests/bench_cmd_tests.rs
//! End-to-end tests for `ubel bench` (TB2 MVP).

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
fn bench_runs_plain_and_tuned_benchmarks() {
    let src = r#"
@bench
fn sum_loop() void {
    let mut i = 0
    let mut total = 0
    while i < 20 {
        total += i
        i += 1
    }
    assert.eq(total, 190)
}

@bench(warmup = 1, iters = 3)
fn tuned_work() {
    let x = 2 + 2
    assert.eq(x, 4)
}

@bench(ignore)
fn skipped_bench() void {
    panic("must not run")
}
"#;
    let f = ubl(src);
    ubel()
        .arg("bench").arg(f.path())
        .assert()
        .success()
        .stdout(contains("sum_loop ... ok"))
        .stdout(contains("tuned_work ... ok"))
        .stdout(contains("skipped_bench ... ignored"))
        .stdout(contains("2 measured; 0 failed; 1 ignored"));
}

#[test]
fn bench_isolates_statics_between_benchmarks() {
    let src = r#"
static COUNTER: int = 0

@bench(warmup = 0, iters = 1)
fn first_bumps_counter() void {
    COUNTER += 1
    assert.eq(COUNTER, 1)
}

@bench(warmup = 0, iters = 1)
fn second_sees_fresh_counter() void {
    assert.eq(COUNTER, 0)
    COUNTER += 1
    assert.eq(COUNTER, 1)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("bench").arg(f.path())
        .assert()
        .success()
        .stdout(contains("2 measured; 0 failed; 0 ignored"));
}

#[test]
fn bench_ignores_main_with_warning_while_check_stays_quiet() {
    let src = r#"
fn main() void {
    panic("main must not run under ubel bench")
}

@bench(warmup = 0, iters = 2)
fn passes_without_main() void {
    assert.eq(1, 1)
}
"#;
    let f = ubl(src);
    ubel()
        .arg("bench").arg(f.path())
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
fn bench_list_filter_exact_overrides_and_json_work() {
    let src = r#"
@bench
fn alpha() void {
    assert.true(true)
}

@bench
fn alpha_two() void {
    assert.true(true)
}

@bench(ignore)
fn beta() void {
    assert.true(true)
}
"#;
    let f = ubl(src);

    ubel()
        .arg("bench").arg(f.path()).arg("--list")
        .assert()
        .success()
        .stdout(contains("alpha"))
        .stdout(contains("alpha_two"))
        .stdout(contains("beta (ignored)"));

    ubel()
        .arg("bench").arg(f.path()).arg("--filter").arg("alpha").arg("--warmup").arg("0").arg("--iters").arg("2")
        .assert()
        .success()
        .stdout(contains("2 measured; 0 failed; 0 ignored"));

    ubel()
        .arg("bench").arg(f.path()).arg("--exact").arg("alpha").arg("--warmup").arg("1").arg("--iters").arg("4").arg("--json")
        .assert()
        .success()
        .stdout(contains("\"ok\": true"))
        .stdout(contains("\"name\": \"alpha\""))
        .stdout(contains("\"warmup\": 1"))
        .stdout(contains("\"iters\": 4"))
        .stdout(contains("\"iterations\": 4"))
        .stdout(contains("\"measured\": 1"));
}

#[test]
fn bench_reports_bench_diagnostic_codes_and_usage_errors() {
    let dup = ubl("@bench\n@bench\nfn twice() void {}\n");
    ubel()
        .arg("bench").arg(dup.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-006"));

    let unknown_arg = ubl("@bench(iters = 0)\nfn bad_arg() void {}\n");
    ubel()
        .arg("bench").arg(unknown_arg.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-007"));

    let bad_sig = ubl("@bench\nfn takes_arg(x: int) void {}\n");
    ubel()
        .arg("bench").arg(bad_sig.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-008"));

    let bad_async = ubl("@bench\nasync fn async_bench() Task<void> {}\n");
    ubel()
        .arg("bench").arg(bad_async.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-008"));

    let ok = ubl("@bench\nfn b() void {}\n");
    ubel()
        .arg("bench").arg(ok.path()).arg("--iters").arg("0")
        .assert()
        .code(2);
}

#[test]
fn bench_runs_criterion_bencher_iter_setup_and_black_box() {
    let src = r#"
@bench(warmup = 1, iters = 3)
fn with_iter(b: Bencher) void {
    b.iter(fn() {
        let mut i = 0
        let mut acc = 0
        while i < 10 {
            acc += black_box(i)
            i += 1
        }
        assert.eq(black_box(acc), 45)
    })
}

@bench(warmup = 1, iters = 3)
fn with_setup(b: Bencher) {
    b.iter_with_setup(
        fn() { return black_box(21) },
        fn(n: int) {
            let doubled: int = black_box(n * 2)
            assert.eq(doubled, 42)
        }
    )
}
"#;
    let f = ubl(src);
    ubel()
        .arg("bench").arg(f.path())
        .assert()
        .success()
        .stdout(contains("with_iter ... ok"))
        .stdout(contains("with_setup ... ok"))
        .stdout(contains("2 measured; 0 failed; 0 ignored"));
}

#[test]
fn bench_fails_when_bencher_never_calls_iter_and_rejects_wrong_param_type() {
    let missing = ubl("@bench\nfn forgets_iter(b: Bencher) void {}\n");
    ubel()
        .arg("bench").arg(missing.path())
        .assert()
        .code(1)
        .stdout(contains("forgets_iter ... FAILED"))
        .stdout(contains("did not call"));

    let wrong = ubl("@bench\nfn wrong_param(x: int) void {}\n");
    ubel()
        .arg("bench").arg(wrong.path())
        .assert()
        .code(1)
        .stderr(contains("TEST-008"));
}

#[test]
fn bench_save_compare_markdown_and_flag_validation() {
    let src = r#"@bench(warmup = 0, iters = 6)
fn steady() void {
    let mut i = 0
    let mut acc = 0
    while i < 20 {
        acc += i
        i += 1
    }
    assert.eq(acc, 190)
}"#;
    let f = ubl(src);
    let dir = tempfile::tempdir().unwrap();
    let baseline = dir.path().join("baseline.json");
    let report = dir.path().join("bench.md");

    ubel()
        .arg("bench").arg(f.path())
        .arg("--verbose")
        .arg("--save-baseline").arg(&baseline)
        .arg("--markdown").arg(&report)
        .assert()
        .success()
        .stdout(contains("p95="))
        .stdout(contains("ci=["));

    let saved = std::fs::read_to_string(&baseline).unwrap();
    assert!(saved.contains("\"schema_version\": 1"));
    assert!(saved.contains("\"samples_ns\""));

    let md = std::fs::read_to_string(&report).unwrap();
    assert!(md.contains("| Benchmark |"));
    assert!(md.contains("`steady`"));

    ubel()
        .arg("bench").arg(f.path())
        .arg("--compare").arg(&baseline)
        .arg("--fail-on-regression").arg("10")
        .arg("--json")
        .assert()
        .success()
        .stdout(contains("\"comparisons\""))
        .stdout(contains("\"p95_ms\""))
        .stdout(contains("\"ci_low_ms\""));

    ubel()
        .arg("bench").arg(f.path())
        .arg("--fail-on-regression").arg("5")
        .assert()
        .code(2);

    ubel()
        .arg("bench").arg(f.path())
        .arg("--compare").arg(&baseline)
        .arg("--fail-on-regression").arg("-1")
        .assert()
        .code(2);

    let missing = dir.path().join("missing.json");
    ubel()
        .arg("bench").arg(f.path())
        .arg("--compare").arg(&missing)
        .assert()
        .code(2);
}

#[test]
fn bench_supports_batch_size_auto_batch_and_throughput() {
    let src = r#"
@bench(warmup = 0, iters = 3)
fn explicit_batch(b: Bencher) void {
    b.batch_size(4)
    b.bytes(64)
    b.elements(8)
    b.iter(fn() {
        let mut i = 0
        let mut acc = 0
        while i < 8 {
            acc += black_box(i)
            i += 1
        }
        assert.eq(black_box(acc), 28)
    })
}

@bench(warmup = 0, iters = 3)
fn setup_batch(b: Bencher) void {
    b.iter_with_setup(
        fn() { return black_box(21) },
        fn(n: int) {
            assert.eq(black_box(n * 2), 42)
        }
    )
}

@bench(warmup = 0, iters = 2)
fn plain_auto() void {
    assert.eq(black_box(2 + 2), 4)
}
"#;
    let f = ubl(src);
    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("tb5.md");

    ubel()
        .arg("bench").arg(f.path())
        .arg("--exact").arg("explicit_batch")
        .arg("--verbose")
        .arg("--markdown").arg(&md_path)
        .assert()
        .success()
        .stdout(contains("batch=4"))
        .stdout(contains("elem/s"));

    let md = std::fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("| Batch | Throughput |"));
    assert!(md.contains("| 4 |"));

    ubel()
        .arg("bench").arg(f.path())
        .arg("--exact").arg("explicit_batch")
        .arg("--json")
        .assert()
        .success()
        .stdout(contains("\"batch_size\": 4"))
        .stdout(contains("\"bytes_per_iter\": 64"))
        .stdout(contains("\"elements_per_iter\": 8"))
        .stdout(contains("\"bytes_per_sec\":"))
        .stdout(contains("\"elements_per_sec\":"));

    ubel()
        .arg("bench").arg(f.path())
        .arg("--auto-batch")
        .assert()
        .success()
        .stdout(contains("setup_batch ... ok"))
        .stdout(contains("plain_auto ... ok"));

    ubel()
        .arg("bench").arg(f.path())
        .arg("--exact").arg("plain_auto")
        .arg("--target-sample-us").arg("50")
        .assert()
        .success()
        .stdout(contains("plain_auto ... ok"));

    ubel()
        .arg("bench").arg(f.path())
        .arg("--target-sample-us").arg("0")
        .assert()
        .code(2);

    let bad_batch = ubl("@bench\nfn z(b: Bencher) void {\n    b.batch_size(0)\n    b.iter(fn() {})\n}\n");
    ubel()
        .arg("bench").arg(bad_batch.path())
        .assert()
        .code(1)
        .stderr(contains("batch_size"));

    let bad_bytes = ubl("@bench\nfn neg(b: Bencher) void {\n    b.bytes(-1)\n    b.iter(fn() {})\n}\n");
    ubel()
        .arg("bench").arg(bad_bytes.path())
        .assert()
        .code(1)
        .stderr(contains("bytes"));

    let bad_type = ubl("@bench\nfn s(b: Bencher) void {\n    b.bytes(\"bad\")\n    b.iter(fn() {})\n}\n");
    ubel()
        .arg("bench").arg(bad_type.path())
        .assert()
        .code(1);
}

#[test]
fn bench_abba_and_exact_p_value_end_to_end() {
    let prog_a = ubl("fn main() void {\n    let mut i = 0\n    let mut acc = 0\n    while i < 50 {\n        acc += i\n        i += 1\n    }\n    assert.eq(acc, 1225)\n}\n");
    let prog_b = ubl("fn main() void {\n    let mut i = 0\n    let mut acc = 0\n    while i < 50 {\n        acc += i\n        i += 1\n    }\n    assert.eq(acc, 1225)\n}\n");
    let bin = env!("CARGO_BIN_EXE_ubel");
    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("abba.md");

    ubel()
        .arg("bench")
        .arg("--abba-a").arg(bin)
        .arg("--abba-a-arg").arg("run")
        .arg("--abba-a-arg").arg(prog_a.path())
        .arg("--abba-b").arg(bin)
        .arg("--abba-b-arg").arg("run")
        .arg("--abba-b-arg").arg(prog_b.path())
        .arg("--abba-rounds").arg("3")
        .arg("--abba-warmup").arg("0")
        .arg("--markdown").arg(&md_path)
        .arg("--json")
        .assert()
        .success()
        .stdout(contains("\"abba\""))
        .stdout(contains("\"schedule\""))
        .stdout(contains("\"iterations\": 6"))
        .stdout(contains("\"welch_p_value\""));

    let md = std::fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("| Side | Command |"));
    assert!(md.contains("| p-value | Verdict |"));

    // Validation errors exit with usage code 2.
    ubel()
        .arg("bench")
        .arg("--abba-a").arg(bin)
        .assert()
        .code(2);

    ubel()
        .arg("bench")
        .arg("--abba-a").arg(bin)
        .arg("--abba-b").arg(bin)
        .arg("--abba-rounds").arg("0")
        .assert()
        .code(2);

    ubel()
        .arg("bench")
        .arg(prog_a.path())
        .arg("--abba-a").arg(bin)
        .arg("--abba-b").arg(bin)
        .assert()
        .code(2);

    ubel()
        .arg("bench")
        .arg("--abba-a").arg(bin)
        .arg("--abba-a-arg").arg("nonexistent-subcommand-tb6")
        .arg("--abba-b").arg(bin)
        .arg("--abba-b-arg").arg("run")
        .arg("--abba-b-arg").arg(prog_b.path())
        .arg("--abba-rounds").arg("1")
        .arg("--abba-warmup").arg("0")
        .assert()
        .code(2);
}

#[test]
fn bench_discovers_across_multiple_explicit_files() {
    let a = ubl("@bench(warmup = 0, iters = 1)\nfn from_a() void { assert.eq(1, 1) }\n");
    let b = ubl("@bench(warmup = 0, iters = 1)\nfn from_b() void { assert.eq(2, 2) }\n");
    ubel()
        .arg("bench").arg(a.path()).arg(b.path())
        .assert()
        .success()
        .stdout(contains("from_a ... ok"))
        .stdout(contains("from_b ... ok"))
        .stdout(contains("2 measured; 0 failed; 0 ignored"));
}
