//! `Task.spawn` takes a task that is `Send` (docs/ASYNC_SYNC_DESIGN.md, AS4b).
//!
//! What a task takes (its receiver, its arguments, what an `async { }` block mentions from outside
//! it) and what it gives back all cross to a worker when it is spawned, so all of it has to be
//! `Send` (`TYPE-147`). A task that is only awaited needs none of that. Where a task came from is
//! followed through `let`, branches and blocks; a task that came through a parameter, a field or a
//! collection is not known to be `Send`. A function of the program is `Send`, a closure is not.
//!
//! The `.ubl` fixtures show whole programs accepted or rejected. These tests pin the wording of
//! each reason and the edges of what is followed.

use ubel_stratum_rd::check_source;

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

fn messages(source: &str) -> Vec<String> {
    check_source(source).diagnostics.iter().map(|d| d.message.clone()).collect()
}

const WORK: &str = "async fn work(n: int) Task<int> {\n    return n * 2\n}\n\n";
const TAKE: &str = "async fn take(s: Shared<int>) Task<int> {\n    return 1\n}\n\n";
const MAIN: &str = "\nfn main() void {\n}\n";

fn program(body: &str) -> String {
    format!("{WORK}{body}{MAIN}")
}

fn spawn_error(reason: &str) -> String {
    format!("`Task.spawn` needs a task that is `Send`, but {reason}")
}

const NOT_BUILT_HERE: &str = "this task is not known to be `Send`: it was not built by an async call or an `async` block in this function, or it came through a parameter, a field or a collection";

// ── What is accepted ─────────────────────────────────────────────

#[test]
fn a_task_built_from_sendable_arguments_can_be_spawned() {
    let src = program("fn go() void {\n    let t = Task.spawn(work(1))\n    t.join()\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_let_bound_task_remembers_where_it_came_from() {
    let src = program(
        "fn go() void {\n    let t = work(1)\n    Task.spawn(t)\n    let u: Task<int> = work(2)\n    Task.spawn(u)\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_short_declaration_remembers_it_too() {
    let src = program("fn go() void {\n    t := work(1)\n    Task.spawn(t)\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn an_async_block_takes_only_the_names_it_mentions_from_outside() {
    // `s` is not `Send` and is not mentioned in the block, so it does not matter.
    let src = program(
        "fn go(s: Shared<int>) void {\n    let base = 4\n    let t = Task.spawn(async { base + 1 })\n    t.join()\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_name_the_block_declares_itself_is_not_taken_from_outside() {
    let src = program(
        "fn go() void {\n    let t = Task.spawn(async {\n        let inner = work(2)\n        return await inner\n    })\n    t.join()\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn constants_and_functions_of_the_program_are_not_captured() {
    let src = program(
        "const K = 5\n\nfn triple(n: int) int {\n    return n * 3\n}\n\nfn go() void {\n    let t = Task.spawn(async { triple(K) })\n    t.join()\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_task_that_is_only_awaited_needs_no_send() {
    let src = format!(
        "{TAKE}async fn go(s: Shared<int>) Task<int> {{\n    let t = take(s)\n    let again = await take(s)\n    return await t\n}}\n{MAIN}");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn branches_that_all_build_sendable_tasks_can_be_spawned() {
    let src = program(
        "fn go(c: bool) void {\n    let t = if c { work(1) } else { work(2) }\n    Task.spawn(t)\n    Task.spawn(if c { work(3) } else { work(4) })\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_method_of_a_receiver_that_is_send_can_be_spawned() {
    let src = program(
        "struct Counter { n: int }\n\nimpl Send for Counter {\n}\n\nextend Counter {\n    async fn plus(self, k: int) Task<int> {\n        return self.n + k\n    }\n}\n\n\
         fn go(c: Counter) void {\n    Task.spawn(c.plus(5))\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_user_struct_with_an_impl_can_be_an_argument_and_a_result() {
    let src = program(
        "struct Job { id: int }\n\nimpl Send for Job {\n}\n\nasync fn run(j: Job) Task<Job> {\n    return j\n}\n\n\
         fn go(j: Job) void {\n    Task.spawn(run(j))\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_generic_async_function_is_checked_with_the_types_it_is_called_with() {
    let src = program(
        "async fn same<T>(x: T) Task<T> {\n    return x\n}\n\nfn go() void {\n    Task.spawn(same(7))\n}\n");
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn an_async_method_declared_in_the_struct_body_is_found_like_one_in_an_extend_block() {
    let body = "struct Counter {\n    n: int\n\n    async fn plus(self, k: int) Task<int> {\n        return self.n + k\n    }\n}\n\n";
    let refused = program(&format!("{body}fn go(c: Counter) void {{\n    Task.spawn(c.plus(5))\n}}\n"));
    assert_eq!(
        messages(&refused),
        vec![spawn_error("the receiver of `plus` has type `Counter`, which is not `Send`")]
    );
    let accepted = program(&format!("{body}impl Send for Counter {{\n}}\n\nfn go(c: Counter) void {{\n    Task.spawn(c.plus(5))\n}}\n"));
    assert_eq!(codes(&accepted), Vec::<&str>::new());
}

#[test]
fn an_async_block_in_a_method_takes_self() {
    let src = program(
        "struct Counter { n: int }\n\nextend Counter {\n    fn later(self) Task<int> {\n        return Task.spawn(async { self.n })\n    }\n}\n");
    assert_eq!(
        messages(&src),
        vec![spawn_error("the captured `self` has type `Counter`, which is not `Send`")]
    );
    let with_impl = program(
        "struct Counter { n: int }\n\nimpl Send for Counter {\n}\n\nextend Counter {\n    fn later(self) Task<int> {\n        return Task.spawn(async { self.n })\n    }\n}\n");
    assert_eq!(codes(&with_impl), Vec::<&str>::new());
}

#[test]
fn an_elif_branch_is_followed_like_the_others() {
    let src = format!(
        "{TAKE}{WORK}fn go(c: bool, d: bool, s: Shared<int>) void {{\n    let t = if c {{\n        work(1)\n    }} elif d {{\n        take(s)\n    }} else {{\n        work(2)\n    }}\n    Task.spawn(t)\n}}\n{MAIN}");
    assert_eq!(
        messages(&src),
        vec![spawn_error("argument 1 of `take` has type `Shared<int>`, which is not `Send`")]
    );
}

#[test]
fn an_elif_that_could_be_a_closure_makes_the_result_one() {
    let src = program(&format!(
        "{CALL}fn go(c: bool, d: bool) void {{\n    let k = 3\n    let add = fn(x: int) x + k\n    let f = if c {{\n        double\n    }} elif d {{\n        add\n    }} else {{\n        double\n    }}\n    Task.spawn(call(f))\n}}\n"));
    assert_eq!(codes(&src), vec!["TYPE-147"]);
}

#[test]
fn a_match_of_tasks_is_followed_arm_by_arm() {
    let all_built = program(
        "fn go(n: int) void {\n    let t = match n {\n        1 => work(1),\n        _ => work(2),\n    }\n    Task.spawn(t)\n}\n");
    assert_eq!(codes(&all_built), Vec::<&str>::new());
    let one_not = program(
        "fn go(n: int, other: Task<int>) void {\n    Task.spawn(match n {\n        1 => work(1),\n        _ => other,\n    })\n}\n");
    assert_eq!(codes(&one_not), vec!["TYPE-147"]);
    assert!(messages(&one_not)[0].contains("the task `other` is not known to be `Send`"), "{:?}", messages(&one_not));
    // Through a `let` the reason is about the variable, which is what `Task.spawn` is given.
    let through_let = program(
        "fn go(n: int, other: Task<int>) void {\n    let t = match n {\n        1 => work(1),\n        _ => other,\n    }\n    Task.spawn(t)\n}\n");
    assert!(messages(&through_let)[0].contains("the task `t` is not known to be `Send`"), "{:?}", messages(&through_let));
}

#[test]
fn a_generic_function_hands_back_the_general_function_type() {
    // `T` is bound to the function, and a variable never takes the declared flag up.
    let src = program(&format!(
        "{CALL}fn same<T>(x: T) T {{\n    return x\n}}\n\nfn go() void {{\n    Task.spawn(call(same(double)))\n}}\n"));
    assert_eq!(codes(&src), vec!["TYPE-147"]);
}

// ── Function values ──────────────────────────────────────────────

const CALL: &str = "fn double(x: int) int {\n    return x * 2\n}\n\nfn triple(x: int) int {\n    return x * 3\n}\n\n\
                    async fn call(f: fn(int) int) Task<int> {\n    return f(1)\n}\n\n";

#[test]
fn a_function_of_the_program_goes_into_a_task() {
    let src = program(&format!(
        "{CALL}fn go(c: bool) void {{\n    Task.spawn(call(double))\n    let f = double\n    Task.spawn(call(f))\n    let g = if c {{ double }} else {{ triple }}\n    Task.spawn(call(g))\n}}\n"));
    assert_eq!(codes(&src), Vec::<&str>::new());
}

#[test]
fn a_closure_does_not() {
    let src = program(&format!(
        "{CALL}fn go() void {{\n    let k = 3\n    let add = fn(x: int) x + k\n    Task.spawn(call(add))\n}}\n"));
    assert_eq!(codes(&src), vec!["TYPE-147"]);
    assert_eq!(
        messages(&src),
        vec![spawn_error("argument 1 of `call` has type `fn(int) int`, which is not `Send`")]
    );
}

#[test]
fn a_function_that_came_through_a_parameter_is_not_known_to_be_a_function_of_the_program() {
    let src = program(&format!(
        "{CALL}async fn wrap(f: fn(int) int) Task<int> {{\n    return await Task.spawn(call(f))\n}}\n"));
    assert_eq!(codes(&src), vec!["TYPE-147"]);
}

#[test]
fn a_mutable_variable_cannot_vouch_for_the_function_it_holds() {
    // It could be given a closure later.
    let src = program(&format!(
        "{CALL}fn go() void {{\n    let mut f = double\n    Task.spawn(call(f))\n}}\n"));
    assert_eq!(codes(&src), vec!["TYPE-147"]);
}

#[test]
fn a_branch_that_could_be_a_closure_makes_the_result_one() {
    let src = program(&format!(
        "{CALL}fn go(c: bool) void {{\n    let k = 3\n    let add = fn(x: int) x + k\n    let f = if c {{ double }} else {{ add }}\n    Task.spawn(call(f))\n}}\n"));
    assert_eq!(codes(&src), vec!["TYPE-147"]);
}

#[test]
fn the_same_goes_for_an_arm_and_for_an_element() {
    let by_match = program(&format!(
        "{CALL}fn go(n: int) void {{\n    let k = 3\n    let add = fn(x: int) x + k\n    let f = match n {{\n        1 => add,\n        _ => double,\n    }}\n    Task.spawn(call(f))\n}}\n"));
    assert_eq!(codes(&by_match), vec!["TYPE-147"]);
    let by_array = program(&format!(
        "{CALL}fn go() void {{\n    let k = 3\n    let add = fn(x: int) x + k\n    let fs = [double, add]\n    Task.spawn(call(fs[0]))\n}}\n"));
    assert_eq!(codes(&by_array), vec!["TYPE-147"]);
}

#[test]
fn a_function_put_in_a_collection_or_a_tuple_is_no_longer_known_to_be_one_of_the_program() {
    // The collection can be given a closure later, so what it holds is the general function type.
    let pushed = program(&format!(
        "{CALL}fn go() void {{\n    let k = 3\n    let add = fn(x: int) x + k\n    let fs = [double]\n    fs.push(add)\n    Task.spawn(call(fs[1]))\n}}\n"));
    assert_eq!(codes(&pushed), vec!["TYPE-147"]);
    let alone = program(&format!(
        "{CALL}fn go() void {{\n    let fs = [double]\n    Task.spawn(call(fs[0]))\n}}\n"));
    assert_eq!(codes(&alone), vec!["TYPE-147"]);
    let tupled = program(&format!(
        "{CALL}fn go() void {{\n    let pair = (double, 1)\n    Task.spawn(call(pair[0]))\n}}\n"));
    assert_eq!(codes(&tupled), vec!["TYPE-147"]);
    let keyed = program(&format!(
        "{CALL}fn go() void {{\n    let by_name = {{ \"d\" = double }}\n    Task.spawn(call(by_name[\"d\"]))\n}}\n"));
    assert_eq!(codes(&keyed), vec!["TYPE-147"]);
}

#[test]
fn a_closure_as_the_result_is_refused_too() {
    let src = "async fn make() Task<fn(int) int> {\n    let k = 2\n    return fn(x: int) x + k\n}\n\nfn go() void {\n    Task.spawn(make())\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), vec!["TYPE-147"]);
    assert_eq!(
        messages(src),
        vec![spawn_error("the result of `make` has type `fn(int) int`, which is not `Send`")]
    );
}

// ── What is refused, and why ─────────────────────────────────────

#[test]
fn a_shared_argument_names_the_argument() {
    let src = format!("{TAKE}fn go(s: Shared<int>) void {{\n    Task.spawn(take(s))\n}}\n{MAIN}");
    assert_eq!(codes(&src), vec!["TYPE-147"]);
    assert_eq!(
        messages(&src),
        vec![spawn_error("argument 1 of `take` has type `Shared<int>`, which is not `Send`")]
    );
}

#[test]
fn a_struct_with_no_impl_is_refused_by_name() {
    let src = program(
        "struct Job { id: int }\n\nasync fn run(a: int, j: Job) Task<int> {\n    return a\n}\n\nfn go(j: Job) void {\n    Task.spawn(run(1, j))\n}\n");
    assert_eq!(
        messages(&src),
        vec![spawn_error("argument 2 of `run` has type `Job`, which is not `Send`")]
    );
}

#[test]
fn the_receiver_of_a_method_is_one_of_the_values_that_cross() {
    let src = program(
        "struct Counter { n: int }\n\nextend Counter {\n    async fn plus(self, k: int) Task<int> {\n        return self.n + k\n    }\n}\n\n\
         fn go(c: Counter) void {\n    Task.spawn(c.plus(5))\n}\n");
    assert_eq!(
        messages(&src),
        vec![spawn_error("the receiver of `plus` has type `Counter`, which is not `Send`")]
    );
}

#[test]
fn a_name_an_async_block_takes_from_outside_is_checked() {
    let src = program("fn go(s: Shared<int>) void {\n    Task.spawn(async { s })\n}\n");
    assert_eq!(
        messages(&src),
        vec![spawn_error("the captured `s` has type `Shared<int>`, which is not `Send`")]
    );
}

#[test]
fn a_nested_block_hands_the_outer_name_to_every_block_around_it() {
    let src = program(
        "fn go(s: Shared<int>) void {\n    Task.spawn(async {\n        let inner = async { s }\n        return 1\n    })\n}\n");
    assert_eq!(codes(&src), vec!["TYPE-147"]);
    assert!(messages(&src)[0].contains("the captured `s`"), "{:?}", messages(&src));
}

#[test]
fn a_task_cannot_be_an_argument_to_a_task() {
    let src = program(
        "async fn outer(t: Task<int>) Task<int> {\n    return await t\n}\n\nfn go() void {\n    Task.spawn(outer(work(1)))\n}\n");
    assert_eq!(
        messages(&src),
        vec![spawn_error("argument 1 of `outer` has type `Task<int>`, which is not `Send`")]
    );
}

#[test]
fn one_failing_branch_is_enough() {
    let src = format!(
        "{TAKE}{WORK}fn go(c: bool, s: Shared<int>) void {{\n    let t = if c {{ work(1) }} else {{ take(s) }}\n    Task.spawn(t)\n}}\n{MAIN}");
    assert_eq!(
        messages(&src),
        vec![spawn_error("argument 1 of `take` has type `Shared<int>`, which is not `Send`")]
    );
}

#[test]
fn each_failing_spawn_is_one_error() {
    let src = format!(
        "{TAKE}fn go(s: Shared<int>) void {{\n    Task.spawn(take(s))\n    Task.spawn(take(s))\n}}\n{MAIN}");
    assert_eq!(codes(&src), vec!["TYPE-147", "TYPE-147"]);
}

// ── Where a task cannot be followed ──────────────────────────────

#[test]
fn a_task_that_came_through_a_parameter_is_not_known_to_be_send() {
    let src = program("fn go(t: Task<int>) void {\n    Task.spawn(t)\n}\n");
    assert_eq!(messages(&src), vec![spawn_error(&format!("the task `t` is not known to be `Send`: it is not an immutable `let` of an async call or an `async` block in this function"))]);
}

#[test]
fn a_mutable_variable_cannot_vouch_for_the_task_it_holds() {
    let src = program("fn go() void {\n    let mut t = work(1)\n    Task.spawn(t)\n}\n");
    assert_eq!(codes(&src), vec!["TYPE-147"]);
    assert!(messages(&src)[0].contains("the task `t` is not known to be `Send`"), "{:?}", messages(&src));
}

#[test]
fn a_task_returned_by_a_plain_function_is_not_known_to_be_send() {
    let src = program("fn make() Task<int> {\n    return work(1)\n}\n\nfn go() void {\n    Task.spawn(make())\n}\n");
    assert_eq!(messages(&src), vec![spawn_error(NOT_BUILT_HERE)]);
}

#[test]
fn a_task_taken_out_of_a_collection_is_not_known_to_be_send() {
    let src = program(
        "fn go() void {\n    let tasks: List<Task<int>> = List.new()\n    tasks.push(work(1))\n    Task.spawn(tasks[0])\n}\n");
    assert_eq!(messages(&src), vec![spawn_error(NOT_BUILT_HERE)]);
}

#[test]
fn an_if_without_an_else_is_not_a_task() {
    // It has no value, so it is an ordinary type mismatch and not a question of `Send`.
    let src = program("fn go(c: bool) void {\n    Task.spawn(if c { work(1) })\n}\n");
    assert_eq!(codes(&src), vec!["TYPE-101"]);
}

// ── The rest is left alone ───────────────────────────────────────

#[test]
fn a_program_that_declares_its_own_send_is_not_checked() {
    let src = "trait Send {\n    fn go(self) int\n}\n\nstruct Job { id: int }\n\nasync fn run(j: Job) Task<int> {\n    return j.id\n}\n\n\
               fn go(j: Job) void {\n    Task.spawn(run(j))\n}\n\nfn main() void {\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn something_that_is_not_a_task_is_still_a_type_error_and_not_this_one() {
    let src = program("fn go() void {\n    Task.spawn(5)\n}\n");
    assert!(!codes(&src).is_empty());
    assert!(!codes(&src).contains(&"TYPE-147"), "{:?}", codes(&src));
}

#[test]
fn a_declared_function_is_the_same_type_for_every_other_purpose() {
    // The flag is invisible to the rest of the type system: a declared function and a closure
    // both go where a `fn(int) int` is expected, and a list of either is one list.
    let src = program(&format!(
        "{CALL}fn apply(f: fn(int) int, n: int) int {{\n    return f(n)\n}}\n\nfn go() int {{\n    let k = 1\n    let add = fn(x: int) x + k\n    let fs = [double, add, triple]\n    return apply(double, 1) + apply(add, 2) + apply(fs[2], 3)\n}}\n"));
    assert_eq!(codes(&src), Vec::<&str>::new());
}
