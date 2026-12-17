//! A task that nobody awaited reports its failure (docs/ASYNC_SYNC_DESIGN.md, AS6).
//!
//! A task started with `Task.spawn` whose handle is dropped without an `await` or a `join` has no one to
//! hand its panic or its `fail` to. The program goes on, and the failure is reported to the error output,
//! or to the reporter a host set (`interpreter::detached::set_reporter`). The reporter is for the whole
//! process, so this file collects every report in one list and each test names its failure with a text
//! of its own. The slot and its rules are unit tested in `interpreter/pool.rs`.

use std::sync::{Arc, Mutex, Once};

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn codes(source: &str) -> (Stage, Vec<&'static str>) {
    let report = check_source(source);
    let codes = report.diagnostics.iter().map(|d| d.code).collect();
    (report.stage, codes)
}

fn is_clean(source: &str) -> bool {
    matches!(check_source(source).stage, Stage::Clean)
}

fn run_with(source: &str, workers: usize) -> (String, Result<(), String>) {
    assert!(is_clean(source), "program should check clean: {:?}", codes(source).1);
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string())
        .unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, source.to_string())
        .unwrap_or_else(|_| panic!("source should pass sema"));

    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(ctx.int_literal_types);
    interp.set_trait_call_sites(ctx.trait_call_sites);
    interp.set_worker_count(workers);
    let result = interp.run_program(&program).map(|_| ());
    let output = ubel_stratum::builtins::global::io::take_captured_output();
    (output, result)
}

fn run(source: &str, workers: usize) -> String {
    let (output, result) = run_with(source, workers);
    result.unwrap_or_else(|e| panic!("program should finish, ended with: {e}"));
    output
}

fn panic_text(source: &str, workers: usize) -> String {
    run_with(source, workers).1.expect_err("program should panic")
}



static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn collect_reports() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        ubel_stratum::interpreter::detached::set_reporter(Some(Arc::new(|m: &str| {
            SEEN.lock().unwrap().push(m.to_string());
        })));
    });
}

fn reports_with(text: &str) -> Vec<String> {
    SEEN.lock().unwrap().iter().filter(|m| m.contains(text)).cloned().collect()
}

/// A report arrives from a worker thread, a little after the handle was dropped; wait for it.
fn wait_for_reports(text: &str, count: usize) -> Vec<String> {
    for _ in 0..400 {
        let seen = reports_with(text);
        if seen.len() >= count {
            return seen;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    reports_with(text)
}

#[test]
fn a_panic_of_a_task_nobody_awaited_is_reported_and_the_program_goes_on() {
    collect_reports();
    let src = r#"async fn boom() Task<int> {
    panic("reported-panic")
}
fn main() void {
    Task.spawn(boom())
    println("main goes on")
}
"#;
    for workers in [1, 2] {
        assert_eq!(run(src, workers), "main goes on\n", "at {workers} workers");
    }
    let seen = wait_for_reports("reported-panic", 2);
    assert_eq!(seen.len(), 2, "one report for each run: {seen:?}");
    assert!(seen.iter().all(|m| m == "a task panicked and nobody awaited it: reported-panic"), "{seen:?}");
}

#[test]
fn a_failure_of_a_task_nobody_awaited_is_reported_with_its_value() {
    collect_reports();
    let src = r#"async fn checked() Task<int!> {
    fail "reported-failure"
}
fn main() void {
    let t = Task.spawn(checked())
    println("main goes on")
}
"#;
    assert_eq!(run(src, 2), "main goes on\n");
    let seen = wait_for_reports("reported-failure", 1);
    assert_eq!(seen, vec!["a task failed and nobody awaited it: reported-failure".to_string()]);
}

#[test]
fn a_task_that_was_awaited_or_captured_or_returned_is_not_reported() {
    collect_reports();
    let src = r#"async fn boom() Task<int> {
    panic("quiet-awaited")
}
async fn checked() Task<int!> {
    fail "quiet-failure"
}
async fn fine() Task<int> {
    return 1
}
fn main() void {
    Task.spawn(fine())
    try {
        let a = Task.spawn(checked()).join()?
    } catch (e) {
        println("caught")
    }
    try {
        let b = Task.spawn(boom()).capture().join()?
    } catch (e) {
        println($"captured {e}")
    }
}
"#;
    assert_eq!(run(src, 2), "caught\ncaptured quiet-awaited\n");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(reports_with("quiet-").is_empty(), "{:?}", reports_with("quiet-"));
}

#[test]
fn a_task_of_a_scope_is_raised_by_the_block_and_not_reported() {
    collect_reports();
    let src = r#"async fn boom() Task<int> {
    panic("quiet-scoped")
}
fn main() void {
    using let s = Task.scope() {
        s.spawn(boom())
    }
}
"#;
    assert_eq!(run_with(src, 2).1, Err("panic: quiet-scoped".to_string()));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(reports_with("quiet-scoped").is_empty(), "{:?}", reports_with("quiet-scoped"));
}
