//! Async methods in traits (docs/ASYNC_SYNC_DESIGN.md, AS7).
//!
//! A trait method may be `async fn`, with a body (a default) or without one. The signature is written
//! like a function's: `async fn run(self) Task<int>`, so a call has the type `Task<int>`. An impl of
//! the method has to be `async` too (`TYPE-125` otherwise, in both directions). A call through a bound
//! or a `dyn` builds a cold task like a call on a concrete type, and `await` runs it. A trait with
//! an async method is still fit for `dyn`: the result mentions `Task<..>`, not `Self`. The task such a
//! call builds can be given to `Task.spawn` and `s.spawn` when the receiver, the arguments and the
//! result are `Send`: a type parameter says so with a `Send` bound, a `dyn` with `Send` among its
//! traits (`trait Job: Send`). This file runs whole programs at one, two and four workers and checks
//! the diagnostics; the parse and tier rules are in `async_core.rs` and `trait_tiers.rs`.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn codes(source: &str) -> (Stage, Vec<&'static str>) {
    let report = check_source(source);
    let codes = report.diagnostics.iter().map(|d| d.code).collect();
    (report.stage, codes)
}

fn suggestions(source: &str) -> Vec<Option<String>> {
    check_source(source).diagnostics.iter().map(|d| d.suggestion.clone()).collect()
}

fn is_clean(source: &str) -> bool {
    matches!(check_source(source).stage, Stage::Clean)
}

fn messages(source: &str) -> Vec<String> {
    check_source(source).diagnostics.iter().map(|d| d.message.clone()).collect()
}

fn positions(source: &str) -> Vec<(usize, usize)> {
    check_source(source)
        .diagnostics
        .iter()
        .map(|d| (d.primary_span.line as usize, d.primary_span.column as usize))
        .collect()
}

fn pos_of(source: &str, needle: &str) -> (usize, usize) {
    let at = source.find(needle).unwrap_or_else(|| panic!("`{needle}` not in the source"));
    let before = &source[..at];
    let line = before.matches('\n').count() + 1;
    let column = at - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    (line, column)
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

/// A trait with one required method and one default, two impls (the second overrides the default),
/// all `Send`. Programs append their own functions and a `main`.
const JOBS: &str = r#"trait Job: Send {
    async fn run(self) Task<int>

    async fn twice(self) Task<int> {
        let a = await self.run()
        return a * 2
    }
}

struct Add {
    n: int,
}
impl Send for Add { }
impl Job for Add {
    async fn run(self) Task<int> { return self.n + 1 }
}

struct Mul {
    n: int,
}
impl Send for Mul { }
impl Job for Mul {
    async fn run(self) Task<int> { return self.n * 3 }
    async fn twice(self) Task<int> { return 1000 }
}

"#;

fn with_jobs(rest: &str) -> String {
    format!("{JOBS}{rest}")
}

// ── Whole programs ───────────────────────────────────────────────────────────

#[test]
fn a_call_on_the_concrete_type_runs_its_impl_and_the_trait_default() {
    let src = with_jobs(
        "fn main() {\n\
         \x20   println(Add { n = 4 }.run().join())\n\
         \x20   println(Add { n = 4 }.twice().join())\n\
         \x20   println(Mul { n = 5 }.run().join())\n\
         \x20   println(Mul { n = 5 }.twice().join())\n\
         }\n",
    );
    for w in [1, 2, 4] {
        assert_eq!(run(&src, w), "5\n10\n15\n1000\n", "workers {w}");
    }
}

#[test]
fn a_call_through_a_bound_and_through_a_dyn_runs_the_impl_of_the_value() {
    let src = with_jobs(
        "async fn via_bound<T: Job>(j: T) Task<int> {\n\
         \x20   return await j.run()\n\
         }\n\
         async fn via_dyn(j: dyn Job) Task<int> {\n\
         \x20   let a = await j.run()\n\
         \x20   let b = await j.twice()\n\
         \x20   return a + b\n\
         }\n\
         fn main() {\n\
         \x20   println(Task.spawn(via_bound(Add { n = 4 })).join())\n\
         \x20   println(Task.spawn(via_bound(Mul { n = 5 })).join())\n\
         \x20   println(Task.spawn(via_dyn(Add { n = 1 })).join())\n\
         \x20   println(Task.spawn(via_dyn(Mul { n = 2 })).join())\n\
         }\n",
    );
    for w in [1, 2, 4] {
        assert_eq!(run(&src, w), "5\n15\n6\n1006\n", "workers {w}");
    }
}

#[test]
fn a_list_of_dyn_jobs_is_awaited_one_by_one() {
    let src = with_jobs(
        "async fn total(jobs: List<dyn Job>) Task<int> {\n\
         \x20   let mut t = 0\n\
         \x20   for j in jobs {\n\
         \x20       t = t + (await j.run()) + (await j.twice())\n\
         \x20   }\n\
         \x20   return t\n\
         }\n\
         fn make(k: int) dyn Job {\n\
         \x20   if k == 0 {\n\
         \x20       return Add { n = 1 }\n\
         \x20   }\n\
         \x20   return Mul { n = 2 }\n\
         }\n\
         fn main() {\n\
         \x20   let jobs: List<dyn Job> = [make(0), make(1), make(0)]\n\
         \x20   println(Task.spawn(total(jobs)).join())\n\
         }\n",
    );
    for w in [1, 2, 4] {
        assert_eq!(run(&src, w), "1018\n", "workers {w}");
    }
}

#[test]
fn a_call_builds_a_cold_task_through_a_bound_and_a_dyn() {
    // The body of an async method does nothing until the task is awaited, wherever the call is made.
    let src = "trait Hit: Send {\n\
               \x20   async fn hit(self, c: Atomic<int>) Task<int>\n\
               }\n\
               struct H {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for H { }\n\
               impl Hit for H {\n\
               \x20   async fn hit(self, c: Atomic<int>) Task<int> {\n\
               \x20       c.fetch_add(self.n)\n\
               \x20       return self.n\n\
               \x20   }\n\
               }\n\
               async fn via_dyn(h: dyn Hit, c: Atomic<int>) Task<int> {\n\
               \x20   let cold = h.hit(c)\n\
               \x20   println(c.load())\n\
               \x20   let v = await cold\n\
               \x20   println(c.load())\n\
               \x20   return v\n\
               }\n\
               async fn via_bound<T: Hit>(h: T, c: Atomic<int>) Task<int> {\n\
               \x20   let cold = h.hit(c)\n\
               \x20   println(c.load())\n\
               \x20   let v = await cold\n\
               \x20   println(c.load())\n\
               \x20   return v\n\
               }\n\
               fn main() {\n\
               \x20   println(Task.spawn(via_dyn(H { n = 5 }, Atomic.new(0))).join())\n\
               \x20   println(Task.spawn(via_bound(H { n = 6 }, Atomic.new(10))).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "0\n5\n5\n10\n16\n6\n", "workers {w}");
    }
}

#[test]
fn a_task_from_a_trait_method_is_spawned_through_a_send_bound_and_a_send_dyn() {
    let src = with_jobs(
        "fn spawn_bound<T: Job + Send>(j: T) int {\n\
         \x20   let t = j.run()\n\
         \x20   return Task.spawn(t).join()\n\
         }\n\
         fn spawn_direct<T: Job + Send>(j: T) int {\n\
         \x20   return Task.spawn(j.twice()).join()\n\
         }\n\
         fn spawn_dyn(j: dyn Job) int {\n\
         \x20   return Task.spawn(j.run()).join()\n\
         }\n\
         fn main() {\n\
         \x20   println(spawn_bound(Add { n = 4 }))\n\
         \x20   println(spawn_bound(Mul { n = 5 }))\n\
         \x20   println(spawn_direct(Add { n = 4 }))\n\
         \x20   println(spawn_dyn(Mul { n = 2 }))\n\
         \x20   let a = Add { n = 10 }\n\
         \x20   println(Task.spawn(a.run()).join())\n\
         \x20   println(a.twice().join())\n\
         }\n",
    );
    for w in [1, 2, 4] {
        assert_eq!(run(&src, w), "5\n15\n10\n6\n11\n22\n", "workers {w}");
    }
}

#[test]
fn supertraits_generic_traits_and_the_qualified_call_carry_async_along() {
    let src = "trait Base: Send {\n\
               \x20   async fn base(self) Task<int>\n\
               }\n\
               trait Sub: Base {\n\
               \x20   async fn sub(self) Task<int> {\n\
               \x20       let b = await self.base()\n\
               \x20       return b + 100\n\
               \x20   }\n\
               }\n\
               trait Source<T>: Send {\n\
               \x20   async fn next(self) Task<T>\n\
               }\n\
               struct A {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for A { }\n\
               impl Base for A {\n\
               \x20   async fn base(self) Task<int> { return self.n }\n\
               }\n\
               impl Sub for A { }\n\
               impl Source<string> for A {\n\
               \x20   async fn next(self) Task<string> { return $\"item{self.n}\" }\n\
               }\n\
               fn via_super<T: Sub + Send>(x: T) int {\n\
               \x20   return Task.spawn(x.base()).join()\n\
               }\n\
               fn via_dyn_sub(x: dyn Sub) int {\n\
               \x20   return Task.spawn(x.sub()).join()\n\
               }\n\
               fn via_source(x: dyn Source<string>) string {\n\
               \x20   return Task.spawn(x.next()).join()\n\
               }\n\
               fn main() {\n\
               \x20   println(via_super(A { n = 3 }))\n\
               \x20   println(via_dyn_sub(A { n = 3 }))\n\
               \x20   println(via_source(A { n = 3 }))\n\
               \x20   println(Base.base(A { n = 9 }).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "3\n103\nitem3\n9\n", "workers {w}");
    }
}

#[test]
fn an_async_trait_method_may_have_generics_of_its_own() {
    let src = "trait Mapper {\n\
               \x20   async fn map<U>(self, x: U) Task<U>\n\
               }\n\
               struct Id {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for Id { }\n\
               impl Mapper for Id {\n\
               \x20   async fn map<U>(self, x: U) Task<U> { return x }\n\
               }\n\
               async fn use_mapper<M: Mapper>(m: M) Task<string> {\n\
               \x20   return await m.map(\"mapped\")\n\
               }\n\
               fn main() {\n\
               \x20   println(Task.spawn(use_mapper(Id { n = 1 })).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "mapped\n", "workers {w}");
    }
}

#[test]
fn a_fail_in_an_impl_arrives_as_a_fail_through_a_dyn() {
    let src = "trait Checked: Send {\n\
               \x20   async fn get(self) Task<int!>\n\
               }\n\
               struct A {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for A { }\n\
               impl Checked for A {\n\
               \x20   async fn get(self) Task<int!> {\n\
               \x20       if self.n < 0 {\n\
               \x20           fail \"negative\"\n\
               \x20       }\n\
               \x20       return self.n\n\
               \x20   }\n\
               }\n\
               async fn via_checked(x: dyn Checked) Task<int!> {\n\
               \x20   let v = (await x.get())?\n\
               \x20   return v + 1\n\
               }\n\
               fn main() {\n\
               \x20   try {\n\
               \x20       let v = Task.spawn(via_checked(A { n = 4 })).join()?\n\
               \x20       println(v)\n\
               \x20       let w = Task.spawn(via_checked(A { n = -1 })).join()?\n\
               \x20       println(w)\n\
               \x20   } catch (e) {\n\
               \x20       println($\"caught {e}\")\n\
               \x20   }\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "5\ncaught negative\n", "workers {w}");
    }
}

#[test]
fn a_panic_in_an_impl_is_raised_at_the_await_through_a_dyn() {
    let src = "trait Hit: Send {\n\
               \x20   async fn boom(self) Task<int>\n\
               }\n\
               struct H {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for H { }\n\
               impl Hit for H {\n\
               \x20   async fn boom(self) Task<int> {\n\
               \x20       panic(\"boom\")\n\
               \x20   }\n\
               }\n\
               async fn go(h: dyn Hit) Task<int> {\n\
               \x20   return await h.boom()\n\
               }\n\
               fn main() {\n\
               \x20   println(Task.spawn(go(H { n = 1 })).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert!(panic_text(src, w).contains("boom"), "workers {w}");
    }
}

#[test]
fn a_primitive_can_implement_an_async_trait_method() {
    let src = "trait Twice {\n\
               \x20   async fn twice(self) Task<int>\n\
               }\n\
               impl Twice for int {\n\
               \x20   async fn twice(self) Task<int> { return self * 2 }\n\
               }\n\
               async fn via_bound<T: Twice>(x: T) Task<int> {\n\
               \x20   return await x.twice()\n\
               }\n\
               fn main() {\n\
               \x20   println(5.twice().join())\n\
               \x20   println(Task.spawn(via_bound(21)).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "10\n42\n", "workers {w}");
    }
}

#[test]
fn an_async_method_of_a_low_trait_runs() {
    let src = "@tier(low)\n\
               trait LowJob {\n\
               \x20   async fn go(self) Task<int>\n\
               }\n\
               struct L {\n\
               \x20   n: int,\n\
               }\n\
               impl LowJob for L {\n\
               \x20   async fn go(self) Task<int> { return self.n + 1 }\n\
               }\n\
               fn main() {\n\
               \x20   let l = L { n = 41 }\n\
               \x20   println(l.go().join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "42\n", "workers {w}");
    }
}

#[test]
fn a_task_of_a_scope_may_come_from_a_dyn() {
    let src = "trait Base: Send {\n\
               \x20   async fn hit(self, c: Atomic<int>) Task<int>\n\
               }\n\
               struct H {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for H { }\n\
               impl Base for H {\n\
               \x20   async fn hit(self, c: Atomic<int>) Task<int> {\n\
               \x20       c.fetch_add(self.n)\n\
               \x20       return self.n\n\
               \x20   }\n\
               }\n\
               fn scoped(x: dyn Base, c: Atomic<int>) int {\n\
               \x20   using let s = Task.scope() {\n\
               \x20       let t = s.spawn(x.hit(c))\n\
               \x20   }\n\
               \x20   return c.load()\n\
               }\n\
               fn main() {\n\
               \x20   println(scoped(H { n = 7 }, Atomic.new(100)))\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "107\n", "workers {w}");
    }
}

#[test]
fn a_task_from_a_qualified_call_and_from_a_primitive_impl_can_be_spawned() {
    // `Job.run(a)` and `5.twice()` are async calls like the others: a qualified call names no receiver
    // expression and a primitive is no named type, so each is marked where it is resolved.
    let src = "trait Job: Send {\n\
               \x20   async fn run(self) Task<int>\n\
               }\n\
               struct A {\n\
               \x20   n: int,\n\
               }\n\
               impl Send for A { }\n\
               impl Job for A {\n\
               \x20   async fn run(self) Task<int> { return self.n }\n\
               }\n\
               trait Twice {\n\
               \x20   async fn twice(self) Task<int>\n\
               }\n\
               impl Twice for int {\n\
               \x20   async fn twice(self) Task<int> { return self * 2 }\n\
               }\n\
               fn main() {\n\
               \x20   println(Task.spawn(Job.run(A { n = 3 })).join())\n\
               \x20   println(Task.spawn(5.twice()).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "3\n10\n", "workers {w}");
    }
}

#[test]
fn a_qualified_call_checks_the_receiver_like_a_method_call() {
    let src = "trait Job {\n    async fn run(self) Task<int>\n}\nstruct A {\n    n: int,\n}\n\
               impl Job for A {\n    async fn run(self) Task<int> { return self.n }\n}\n\
               fn main() {\n    println(Task.spawn(Job.run(A { n = 3 })).join())\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147"]));
    assert!(messages(src)[0].contains("argument 1 of `run` has type `A`, which is not `Send`"), "{}", messages(src)[0]);
}

// ── The impl has to match ────────────────────────────────────────────────────

#[test]
fn an_impl_that_drops_async_is_type_125_at_the_method() {
    let src = "trait T {\n    async fn go(self) Task<int>\n}\nstruct S {\n    x: int,\n}\n\
               async fn one() Task<int> { return 1 }\n\
               impl T for S {\n    fn go(self) Task<int> { return Task.spawn(one()) }\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-125"]));
    assert_eq!(positions(src), vec![pos_of(src, "fn go(self) Task<int> { return Task.spawn")]);
    let text = &messages(src)[0];
    assert!(text.contains("method `go` does not match trait `T`"), "{text}");
    assert!(text.contains("expected `async fn(self) Task<int>`, found `fn(self) Task<int>`"), "{text}");
}

#[test]
fn an_impl_that_adds_async_is_type_125_too() {
    let src = "trait T {\n    fn go(self) Task<int>\n}\nstruct S {\n    x: int,\n}\n\
               impl T for S {\n    async fn go(self) Task<int> { return 1 }\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-125"]));
    let text = &messages(src)[0];
    assert!(text.contains("expected `fn(self) Task<int>`, found `async fn(self) Task<int>`"), "{text}");
}

#[test]
fn an_async_default_method_may_be_left_to_the_trait_or_overridden_by_an_async_one() {
    let left = with_jobs("fn main() { }\n");
    assert!(is_clean(&left), "{:?}", codes(&left).1);
    let plain_override = "trait T {\n    async fn go(self) Task<int> { return 1 }\n}\nstruct S {\n    x: int,\n}\n\
                          impl T for S {\n    fn go(self) Task<int> { return Task.spawn(one()) }\n}\n\
                          async fn one() Task<int> { return 1 }\nfn main() { }\n";
    assert_eq!(codes(plain_override), (Stage::Sema, vec!["TYPE-125"]));
}

#[test]
fn an_async_trait_signature_has_to_return_a_task() {
    let src = "trait T {\n    async fn run(self) int\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-144"]));
    assert_eq!(positions(src), vec![pos_of(src, "run(self) int")]);
    assert!(messages(src)[0].contains("an async function returns `Task<T>`, found `int`"));
}

#[test]
fn an_async_trait_signature_with_no_result_is_a_task_of_nothing() {
    let src = "trait T {\n    async fn run(self)\n}\nstruct S {\n    x: int,\n}\n\
               impl T for S {\n    async fn run(self) { }\n}\n\
               async fn go<X: T>(x: X) Task<void> {\n    await x.run()\n}\nfn main() { }\n";
    assert!(is_clean(src), "{:?}", codes(src).1);
}

// ── What may be spawned ──────────────────────────────────────────────────────

#[test]
fn a_task_through_a_bound_without_send_or_a_dyn_without_send_is_type_147() {
    let src = "trait Job {\n    async fn run(self) Task<int>\n}\n\
               fn unbounded<T: Job>(j: T) int {\n    return Task.spawn(j.run()).join()\n}\n\
               fn plain_dyn(j: dyn Job) int {\n    return Task.spawn(j.run()).join()\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147", "TYPE-147"]));
    let all = messages(src);
    assert!(all[0].contains("the receiver of `run` has type `T`, which is not `Send`"), "{}", all[0]);
    assert!(all[1].contains("the receiver of `run` has type `dyn Job`, which is not `Send`"), "{}", all[1]);
    assert_eq!(
        positions(src),
        vec![pos_of(src, "Task.spawn(j.run()).join()\n}\nfn plain_dyn"), pos_of(src, "Task.spawn(j.run()).join()\n}\nfn main")]
    );
}

#[test]
fn a_concrete_receiver_that_is_not_send_cannot_be_spawned() {
    let src = "trait Job {\n    async fn run(self) Task<int>\n}\nstruct A {\n    n: int,\n}\n\
               impl Job for A {\n    async fn run(self) Task<int> { return self.n }\n}\n\
               fn main() {\n    let a = A { n = 1 }\n    println(Task.spawn(a.run()).join())\n}\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147"]));
    assert!(messages(src)[0].contains("the receiver of `run` has type `A`, which is not `Send`"), "{}", messages(src)[0]);
}

#[test]
fn an_argument_that_is_not_send_cannot_go_into_a_task_from_a_trait_method() {
    let src = "trait Job: Send {\n    async fn run(self, p: Plain) Task<int>\n}\n\
               struct Plain {\n    n: int,\n}\n\
               struct A {\n    n: int,\n}\nimpl Send for A { }\n\
               impl Job for A {\n    async fn run(self, p: Plain) Task<int> { return p.n }\n}\n\
               fn go(j: dyn Job) int {\n    return Task.spawn(j.run(Plain { n = 1 })).join()\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147"]));
    assert!(messages(src)[0].contains("which is not `Send`"), "{}", messages(src)[0]);
}

#[test]
fn a_scope_takes_a_task_from_a_dyn_only_when_the_dyn_is_send() {
    let src = "trait Job {\n    async fn run(self) Task<int>\n}\n\
               fn go(j: dyn Job) int {\n    using let s = Task.scope() {\n        let t = s.spawn(j.run())\n    }\n    return 1\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-147"]));
    let text = &messages(src)[0];
    assert!(text.contains("the receiver of `run` has type `dyn Job`, which is not `Send`"), "{text}");
}

#[test]
fn the_suggestion_names_a_bound_or_a_supertrait_where_the_part_is_a_parameter_or_a_dyn() {
    let bound = "trait Job {\n    async fn run(self) Task<int>\n}\n\
                 fn go<T: Job>(j: T) int {\n    return Task.spawn(j.run()).join()\n}\nfn main() { }\n";
    assert_eq!(
        suggestions(bound)[0].as_deref(),
        Some("give the type parameter a `Send` bound (`T: Send`), give the trait of a `dyn` `Send` as a supertrait \
              (`trait Job: Send`), or build the task where it is spawned: `Task.spawn(work(x))`")
    );
    let dynamic = "trait Job {\n    async fn run(self) Task<int>\n}\n\
                   fn go(j: dyn Job) int {\n    return Task.spawn(j.run()).join()\n}\nfn main() { }\n";
    assert_eq!(suggestions(dynamic)[0], suggestions(bound)[0]);
    let scoped = "trait Job {\n    async fn run(self) Task<int>\n}\n\
                  fn go(j: dyn Job) int {\n    using let s = Task.scope() {\n        let t = s.spawn(j.run())\n    }\n    return 1\n}\nfn main() { }\n";
    assert_eq!(
        suggestions(scoped)[0].as_deref(),
        Some("give the type parameter a `Send` bound (`T: Send`), give the trait of a `dyn` `Send` as a supertrait \
              (`trait Job: Send`), borrow only shared data (`&x`) of a `Sync` type, or build the task where it is spawned: \
              `s.spawn(work(&x))`")
    );
}

#[test]
fn the_suggestion_for_a_concrete_type_that_is_not_send_is_unchanged() {
    let src = "trait Job {\n    async fn run(self) Task<int>\n}\nstruct A {\n    n: int,\n}\n\
               impl Job for A {\n    async fn run(self) Task<int> { return self.n }\n}\n\
               fn main() {\n    let a = A { n = 1 }\n    println(Task.spawn(a.run()).join())\n}\n";
    assert_eq!(
        suggestions(src)[0].as_deref(),
        Some("make everything the task takes `Send` (an `impl Send` for a struct or an enum), or build the task where it is spawned: `Task.spawn(work(x))`")
    );
}

#[test]
fn an_async_method_added_to_a_built_in_type_can_be_spawned() {
    // `extend int` and `impl int` give a primitive methods of its own, with no trait in sight.
    let src = "extend int {\n\
               \x20   async fn twice(self) Task<int> { return self * 2 }\n\
               }\n\
               impl int {\n\
               \x20   async fn thrice(self) Task<int> { return self * 3 }\n\
               }\n\
               fn main() {\n\
               \x20   println(Task.spawn(5.twice()).join())\n\
               \x20   println(Task.spawn(5.thrice()).join())\n\
               }\n";
    for w in [1, 2, 4] {
        assert_eq!(run(src, w), "10\n15\n", "workers {w}");
    }
}

#[test]
fn the_suggestion_of_one_spawn_does_not_carry_over_to_the_next() {
    // The first spawn fails on a type parameter; the second on a task that is not known, whose
    // suggestion is the ordinary one. Both for `Task.spawn` and for `s.spawn`.
    let spawned = "trait Job {\n    async fn run(self) Task<int>\n}\n\
                   fn first<T: Job>(j: T) int {\n    return Task.spawn(j.run()).join()\n}\n\
                   fn second(t: Task<int>) int {\n    return Task.spawn(t).join()\n}\nfn main() { }\n";
    assert_eq!(codes(spawned), (Stage::Sema, vec!["TYPE-147", "TYPE-147"]));
    assert_eq!(
        suggestions(spawned)[1].as_deref(),
        Some("make everything the task takes `Send` (an `impl Send` for a struct or an enum), or build the task where it is spawned: `Task.spawn(work(x))`")
    );
    let scoped = "trait Job {\n    async fn run(self) Task<int>\n}\n\
                  fn first<T: Job>(j: T) int {\n    using let s = Task.scope() {\n        let a = s.spawn(j.run())\n    }\n    return 1\n}\n\
                  fn second(t: Task<int>) int {\n    using let s = Task.scope() {\n        let a = s.spawn(t)\n    }\n    return 1\n}\nfn main() { }\n";
    assert_eq!(codes(scoped), (Stage::Sema, vec!["TYPE-147", "TYPE-147"]));
    assert_eq!(
        suggestions(scoped)[1].as_deref(),
        Some("make everything the task takes `Send` (an `impl Send` for a struct or an enum), borrow only shared data (`&x`) of a `Sync` type, or build the task where it is spawned: `s.spawn(work(&x))`")
    );
}

// ── The rest of the checks still apply ───────────────────────────────────────

#[test]
fn self_in_the_task_of_an_async_method_keeps_the_trait_out_of_dyn() {
    // `Task<int>` does not mention `Self`, so an async method does not make a trait unfit for `dyn`;
    // a result that does (`Task<Self>`) still does (`TYPE-138`).
    let fine = "trait Plain {\n    async fn run(self) Task<int>\n}\nfn use_it(p: dyn Plain) int { return 1 }\nfn main() { }\n";
    assert!(is_clean(fine), "{:?}", codes(fine).1);
    let bad = "trait Me {\n    async fn me(self) Task<Self>\n}\nfn use_me(m: dyn Me) int { return 1 }\nfn main() { }\n";
    assert_eq!(codes(bad), (Stage::Sema, vec!["TYPE-138"]));
}

#[test]
fn arguments_of_a_call_through_a_bound_are_checked_and_await_stays_in_async_code() {
    let src = "trait Plain {\n    async fn run(self) Task<int>\n}\nstruct A {\n    n: int,\n}\n\
               impl Plain for A {\n    async fn run(self) Task<int> { return 1 }\n}\n\
               fn bad_count<T: Plain>(x: T) int {\n    return x.run(5).join()\n}\n\
               fn not_async() int {\n    let a = A { n = 1 }\n    let v = await a.run()\n    return v\n}\nfn main() { }\n";
    assert_eq!(codes(src), (Stage::Sema, vec!["TYPE-102", "TYPE-143"]));
}
