//! Optional `Unique<T>?` fields and references to them (D32, slice S4c; docs/LOW_DESIGN.md): `&Unique<T>` goes where
//! `&T` is wanted, `&n.next` is an optional reference that `or` and `match` unwrap, `take()` on a `Unique<T>?` moves the
//! box out and leaves `null`, and moves through an optional are seen. Sema and interpreter; the native build is separate.

use ubel_stratum::ast::arena::AstArena;
use ubel_stratum::interpreter::Interpreter;
use ubel_stratum_rd::{check_source, Stage};

fn run_result(source: &str) -> Result<String, String> {
    let report = check_source(source);
    assert!(matches!(report.stage, Stage::Clean), "program should check clean: {:?}\n{source}", report.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>());
    let tokens = ubel_stratum::lexer::tokenize(source).expect("source should lex");
    let arena = AstArena::new();
    let program = ubel_stratum_rd::parse(&arena, &tokens, source.to_string()).unwrap_or_else(|_| panic!("source should parse"));
    let ctx = ubel_stratum::sema::analyse(&program, &arena, source.to_string()).unwrap_or_else(|_| panic!("source should pass sema"));
    ubel_stratum::builtins::global::io::start_output_capture();
    let mut interp = Interpreter::new(&arena);
    interp.set_int_literal_types(ctx.int_literal_types);
    interp.set_trait_call_sites(ctx.trait_call_sites);
    let result = interp.run_program(&program);
    let output = ubel_stratum::builtins::global::io::take_captured_output();
    result.map(|_| output).map_err(|e| e.to_string())
}

fn run(source: &str) -> String {
    run_result(source).unwrap_or_else(|e| panic!("run failed: {e}\n{source}"))
}

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

const NODE: &str = "struct Node {\n    value: int\n    next: Unique<Node>?\n}\n\n";

/// A list 1, 2, 4 in a local called `head`.
const HEAD: &str = "    let head = Node { value = 1, next = Unique.new(Node { value = 2, next = Unique.new(Node { value = 4, next = null }) }) }\n";

/// `Node`, then `items`, then a LOW `main` with `body`.
fn prog(items: &str, body: &str) -> String {
    format!("{NODE}{items}\n@tier(low)\nfn main() void {{\n{body}\n}}\n")
}

// -- `&Unique<T>` where `&T` is wanted ------------------------------------------------------------------------------------

#[test]
fn a_reference_to_a_unique_goes_into_a_parameter_a_let_a_return_and_a_field() {
    let items = "struct View {\n    at: &Node\n}\n\n@tier(low)\nfn read(n: &Node) int {\n    return n.value\n}\n\n@tier(low)\nfn same(u: &Unique<Node>) &Node {\n    return u\n}\n";
    let body = "    let u = Unique.new(Node { value = 5, next = null })\n    let r: &Node = &u\n    let v = View { at = &u }\n    println(read(&u), r.value, same(&u).value, v.at.value)";
    assert_eq!(run(&prog(items, body)), "5 5 5 5\n");
}

#[test]
fn a_slot_that_says_unique_or_a_type_parameter_takes_the_reference_as_it_is() {
    let items = "@tier(low)\nfn whole(u: &Unique<Node>) int {\n    return u.value\n}\n\n@tier(low)\nfn id<T>(x: &T) &T {\n    return x\n}\n";
    let body = "    let u = Unique.new(Node { value = 5, next = null })\n    println(whole(&u), id(&u).value)";
    assert_eq!(run(&prog(items, body)), "5 5\n");
}

#[test]
fn a_shared_reference_does_not_become_a_mutable_one() {
    let items = "@tier(low)\nfn set(n: &mut Node) void {\n    n.value = 1\n}\n";
    let body = "    let u = Unique.new(Node { value = 5, next = null })\n    set(&u)";
    assert_eq!(codes(&prog(items, body)), vec!["TYPE-101"]);
}

#[test]
fn a_reference_to_an_optional_unique_needs_unwrapping_for_a_plain_reference() {
    let items = "@tier(low)\nfn total(n: &Node) int {\n    if n.next != null {\n        return total(&n.next)\n    }\n    return n.value\n}\n";
    assert_eq!(codes(&prog(items, "    println(1)")), vec!["TYPE-101"]);
}

// -- `&T?`, `or` and `match` ----------------------------------------------------------------------------------------------

#[test]
fn an_optional_reference_parameter_takes_the_field_and_null() {
    let items = "@tier(low)\nfn total(n: &Node?) int {\n    if n == null {\n        return 0\n    }\n    return n.value + total(&n.next)\n}\n";
    let body = format!("{HEAD}    println(total(&head), total(null))");
    assert_eq!(run(&prog(items, &body)), "7 0\n");
}

#[test]
fn or_unwraps_a_reference_to_an_optional() {
    let items = "@tier(low)\nfn total(n: &Node) int {\n    let rest = &n.next or return n.value\n    return n.value + total(rest)\n}\n";
    let body = format!("{HEAD}    println(total(&head))\n    println(total(&head))");
    assert_eq!(run(&prog(items, &body)), "7\n7\n");
}

#[test]
fn a_match_binding_after_the_null_arm_is_the_unwrapped_reference() {
    let items = "@tier(low)\nfn total(n: &Node) int {\n    match &n.next {\n        null => { return n.value }\n        rest => { return n.value + total(rest) }\n    }\n}\n\n@tier(low)\nfn last(n: &Node) int {\n    return match &n.next {\n        null => n.value,\n        rest => last(rest),\n    }\n}\n";
    let body = format!("{HEAD}    println(total(&head), last(&head))");
    assert_eq!(run(&prog(items, &body)), "7 4\n");
}

#[test]
fn a_match_on_the_box_itself_moves_it_out_unwrapped() {
    let items = "@tier(low)\nfn size(n: Unique<Node>) int {\n    return n.value\n}\n";
    let body = format!("{HEAD}    match head.next {{\n        null => println(0),\n        x => println(size(x)),\n    }}");
    assert_eq!(run(&prog(items, &body)), "2\n");
}

#[test]
fn a_tree_is_built_and_summed_through_mutable_references() {
    let items = "struct Tree {\n    value: int\n    left: Unique<Tree>?\n    right: Unique<Tree>?\n}\n\n@tier(low)\nfn sum(t: &Tree?) int {\n    if t == null {\n        return 0\n    }\n    return t.value + sum(&t.left) + sum(&t.right)\n}\n\n@tier(low)\nfn insert(t: &mut Tree, v: int) void {\n    if v < t.value {\n        match &mut t.left {\n            null => { t.left = Unique.new(Tree { value = v, left = null, right = null }) }\n            l => insert(l, v),\n        }\n    } else {\n        match &mut t.right {\n            null => { t.right = Unique.new(Tree { value = v, left = null, right = null }) }\n            r => insert(r, v),\n        }\n    }\n}\n";
    let body = "    let mut root = Tree { value = 50, left = null, right = null }\n    for i in 0 .. 20 {\n        insert(&mut root, (i * 37) % 101)\n    }\n    println(sum(&root))";
    assert_eq!(run(&prog(items, body)), "1020\n");
}

// -- `take()` -------------------------------------------------------------------------------------------------------------

#[test]
fn take_moves_the_box_out_and_leaves_null() {
    let body = format!("{HEAD}    let rest = head.next.take()\n    println(head.next == null, rest.value, rest.next.value)");
    assert_eq!(run(&prog("", &body)), "true 2 4\n");
}

#[test]
fn take_on_null_gives_null() {
    let body = "    let head = Node { value = 1, next = null }\n    let rest = head.next.take()\n    println(rest == null, head.next == null)";
    assert_eq!(run(&prog("", body)), "true true\n");
}

#[test]
fn take_through_a_mutable_reference_writes_the_owner() {
    let items = "@tier(low)\nfn push(list: &mut Node, v: int) void {\n    let old = list.next.take()\n    list.next = Unique.new(Node { value = v, next = old })\n}\n";
    let body = "    let mut head = Node { value = 1, next = null }\n    push(&mut head, 2)\n    push(&mut head, 3)\n    println(head.next.value, head.next.next.value)";
    assert_eq!(run(&prog(items, body)), "3 2\n");
}

#[test]
fn a_list_is_walked_by_taking_each_box() {
    let body = format!("{HEAD}    let mut cur = head.next.take()\n    let mut sum = 0\n    while cur != null {{\n        sum += cur.value\n        cur = cur.next.take()\n    }}\n    println(sum, cur == null)");
    assert_eq!(run(&prog("", &body)), "6 true\n");
}

#[test]
fn a_list_is_walked_by_moving_out_of_each_box() {
    let body = "    let mut cur: Unique<Node>? = Unique.new(Node { value = 1, next = Unique.new(Node { value = 2, next = null }) })\n    let mut sum = 0\n    loop {\n        let node = cur or break\n        sum += node.value\n        cur = node.next\n    }\n    println(sum)";
    assert_eq!(run(&prog("", body)), "3\n");
}

#[test]
fn take_on_an_optional_is_not_the_owned_structs_own_take() {
    let source = "struct Job {\n    id: int\n\n    @tier(low)\n    fn take(self) int {\n        return self.id\n    }\n}\n\nstruct Slot {\n    job: Unique<Job>?\n}\n\n@tier(low)\nfn main() void {\n    let slot = Slot { job = Unique.new(Job { id = 9 }) }\n    let job = slot.job.take() or return;\n    println(slot.job == null, job.id)\n    println(job.take())\n}\n";
    assert_eq!(run(source), "true 9\n9\n");
}

#[test]
fn a_reference_has_nothing_to_take_or_replace() {
    let optional = "@tier(low)\nfn f(slot: &mut Unique<Node>?) void {\n    let x = slot.take()\n}\n";
    let plain = "@tier(low)\nfn g(slot: &mut Unique<int>) void {\n    slot.set(1)\n}\n";
    assert_eq!(codes(&prog(optional, "    println(1)")), vec!["TYPE-104"]);
    assert_eq!(codes(&prog(plain, "    println(1)")), vec!["TYPE-104"]);
}

#[test]
fn get_still_reads_through_a_reference() {
    let items = "@tier(low)\nfn peek(p: &Unique<Node>, q: &Unique<int>) int {\n    return p.get().value + q.get()\n}\n";
    let body = "    let p = Unique.new(Node { value = 4, next = null })\n    let q = Unique.new(9)\n    println(peek(&p, &q))";
    assert_eq!(run(&prog(items, body)), "13\n");
}

// -- Moves and types through an optional ------------------------------------------------------------------------------------

#[test]
fn a_field_moved_out_through_an_optional_is_gone() {
    let body = "    let cur: Unique<Node>? = Unique.new(Node { value = 1, next = null })\n    let a = cur.next\n    let b = cur.next";
    assert_eq!(codes(&prog("", body)), vec!["MOVE-001"]);
}

#[test]
fn a_box_moved_out_by_or_cannot_be_taken_again() {
    let body = "    let head = Node { value = 1, next = null }\n    let n = head.next or return;\n    let x = head.next.take()";
    assert_eq!(codes(&prog("", body)), vec!["MOVE-001"]);
}

#[test]
fn a_field_read_through_an_optional_has_the_fields_type() {
    let body = format!("{HEAD}    let s: string = head.next.value");
    assert_eq!(codes(&prog("", &body)), vec!["TYPE-101"]);
}

#[test]
fn a_null_box_used_as_a_node_panics_at_run_time() {
    let body = "    let head = Node { value = 1, next = null }\n    println(head.next.value)";
    let err = run_result(&prog("", body)).expect_err("reading through null should fail");
    assert!(err.contains("null"), "{err}");
}

#[test]
fn a_local_and_a_list_element_are_left_null_by_take() {
    let body = "    let mut cur: Unique<Node>? = Unique.new(Node { value = 1, next = null })\n    let a = cur.take()\n    println(cur == null, a.value)\n    let b: Unique<Node>? = Unique.new(Node { value = 2, next = null })\n    let mut xs = [b]\n    let first = xs[0].take()\n    println(xs[0] == null, first.value)";
    assert_eq!(run(&prog("", body)), "true 1\ntrue 2\n");
}

#[test]
fn a_binding_after_the_null_arm_can_be_borrowed_as_a_plain_reference() {
    let items = "@tier(low)\nfn read(n: &Node) int {\n    return n.value\n}\n";
    let body = format!("{HEAD}    match head.next {{\n        null => println(0),\n        x => println(read(&x)),\n    }}");
    assert_eq!(run(&prog(items, &body)), "2\n");
}

#[test]
fn the_owned_values_own_get_comes_first_through_a_reference() {
    let source = "struct Job {\n    id: int\n\n    @tier(low)\n    fn get(self) int {\n        return self.id * 10\n    }\n}\n\n@tier(low)\nfn job(p: &Unique<Job>) int {\n    return p.get()\n}\n\n@tier(low)\nfn item(p: &Unique<List<int>>) int {\n    return p.get(1)\n}\n\n@tier(low)\nfn main() void {\n    let u = Unique.new(Job { id = 7 })\n    let xs = Unique.new([10, 20, 30])\n    println(job(&u), item(&xs))\n}\n";
    assert_eq!(run(source), "70 20\n");
}
