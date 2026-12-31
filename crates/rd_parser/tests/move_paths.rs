//! The LOW move checker works on places (`h`, `h.data`), by Rust's rules (D32, slice S4a; docs/LOW_DESIGN.md):
//! partial moves, a new value revives a place, nothing moves out of a reference or an element. What is NOT an error is
//! pinned as hard as what is. Also here: the holes of the old whole-name checker, and typing a field read through `&`.

use ubel_stratum_rd::check_source;

const PRELUDE: &str = r#"struct P {
    x: int
}

struct H {
    data: Unique<P>
    other: Unique<P>
    n: int
}

struct Outer {
    inner: H
    k: int
}

struct Node {
    v: int
    next: Unique<Node>?
}

struct V {
    a: int
}

@copy
struct C {
    a: int
}

@tier(low)
fn eat(p: Unique<P>) int {
    return p.x
}

@tier(low)
fn wrap(p: Unique<P>) Unique<P> {
    return p
}

@tier(low)
fn bump(v: V) V {
    return v
}

@tier(low)
fn two(a: Unique<P>, b: Unique<P>) int {
    return a.x + b.x
}

@tier(low)
fn peek(p: &Unique<P>) int {
    return 1
}

@tier(low)
fn look(h: &H) int {
    return h.n
}

fn main() void {
    println(1)
}
"#;

const H: &str = "    let mut h = H { data = Unique.new(P { x = 1 }), other = Unique.new(P { x = 2 }), n = 3 }\n";
const P: &str = "    let mut p = Unique.new(P { x = 1 })\n";

fn codes(function: &str) -> Vec<&'static str> {
    check_source(&format!("{PRELUDE}\n{function}")).diagnostics.iter().map(|d| d.code).collect()
}

fn messages(function: &str) -> Vec<String> {
    check_source(&format!("{PRELUDE}\n{function}")).diagnostics.iter().map(|d| d.message.clone()).collect()
}

fn low(body: &str) -> Vec<&'static str> {
    codes(&format!("@tier(low)\nfn run() void {{\n{body}\n}}\n"))
}

fn low_h(body: &str) -> Vec<&'static str> {
    low(&format!("{H}{body}"))
}

fn low_p(body: &str) -> Vec<&'static str> {
    low(&format!("{P}{body}"))
}

const NONE: Vec<&str> = Vec::new();

fn moved() -> Vec<&'static str> {
    vec!["MOVE-001"]
}

// -- Partial moves ----------------------------------------------------------------------------------------------------------

#[test]
fn a_field_cannot_be_moved_out_twice() {
    assert_eq!(low_h("    let a = h.data\n    let b = h.data\n"), moved());
    assert_eq!(low_h("    println(eat(h.data) + eat(h.data))\n"), moved());
}

#[test]
fn a_moved_field_cannot_be_read_borrowed_or_written_into() {
    assert_eq!(low_h("    let a = h.data\n    println(h.data.x)\n"), moved());
    assert_eq!(low_h("    let a = h.data\n    println(peek(&h.data))\n"), moved());
    assert_eq!(low_h("    let a = h.data\n    h.data.x = 4\n"), moved());
}

#[test]
fn the_other_fields_stay_usable() {
    let body = "    let a = h.data\n    let b = h.other\n    h.n += 1\n    println(h.n + a.x + b.x)\n";
    assert_eq!(low_h(body), NONE);
}

#[test]
fn the_whole_value_is_not_usable_while_a_part_is_out() {
    assert_eq!(low_h("    let a = h.data\n    let g = h\n"), moved());
    assert_eq!(low_h("    let a = h.data\n    println(look(&h))\n"), moved());
    let body = format!("@tier(low)\nfn run() void {{\n{H}    let a = h.data\n    let g = h\n}}\n");
    assert_eq!(messages(&body), vec!["use of `h` after `h.data` was moved out of it".to_string()]);
}

#[test]
fn a_new_value_revives_the_field_and_the_whole() {
    let body = "    let a = h.data\n    h.data = Unique.new(P { x = 9 })\n    println(look(&h) + h.data.x)\n";
    assert_eq!(low_h(body), NONE);
}

#[test]
fn a_field_of_a_moved_value_cannot_be_assigned() {
    assert_eq!(low_h("    let g = h\n    h.n = 1\n"), moved());
    assert_eq!(low_h("    let g = h\n    h.data = Unique.new(P { x = 9 })\n"), moved());
}

#[test]
fn take_moves_the_field_it_is_called_on() {
    assert_eq!(low_h("    let a = h.data.take()\n    println(a.x + h.n)\n"), NONE);
    assert_eq!(low_h("    let a = h.data.take()\n    println(h.data.x)\n"), moved());
}

#[test]
fn paths_go_as_deep_as_the_fields_do() {
    let o = "    let o = Outer { inner = H { data = Unique.new(P { x = 1 }), other = Unique.new(P { x = 2 }), n = 3 }, k = 4 }\n";
    assert_eq!(low(&format!("{o}    let a = o.inner.data\n    println(o.k + o.inner.n + o.inner.other.x)\n")), NONE);
    assert_eq!(low(&format!("{o}    let a = o.inner.data\n    let i = o.inner\n")), moved());
    assert_eq!(low(&format!("{o}    let i = o.inner\n    println(o.inner.n)\n")), moved());
}

#[test]
fn a_field_of_a_unique_can_be_moved_out_of_it() {
    let u = "    let u = Unique.new(H { data = Unique.new(P { x = 1 }), other = Unique.new(P { x = 2 }), n = 3 })\n";
    assert_eq!(low(&format!("{u}    let a = u.data\n    println(u.n + a.x)\n")), NONE);
    assert_eq!(low(&format!("{u}    let a = u.data\n    let v = u\n")), moved());
}

#[test]
fn copy_values_are_read_not_moved() {
    let body = "    let c = C { a = 1 }\n    let d = c\n    let n = h.n\n    let m = h.n\n    println(c.a + d.a + n + m)\n";
    assert_eq!(low_h(body), NONE);
}

// -- A new value in the same statement ----------------------------------------------------------------------------------------

#[test]
fn a_value_moved_and_replaced_in_one_statement_is_fine() {
    assert_eq!(low_p("    p = wrap(p)\n    println(p.x)\n"), NONE);
    assert_eq!(low("    let mut s = V { a = 1 }\n    s = bump(s)\n    println(s.a)\n"), NONE);
    assert_eq!(low_h("    h.data = wrap(h.data)\n    println(look(&h))\n"), NONE);
}

#[test]
fn a_value_replaced_on_every_turn_of_a_loop_is_fine() {
    assert_eq!(low_p("    for i in 0..3 {\n        p = wrap(p)\n    }\n    println(p.x)\n"), NONE);
    let list = "    let mut head = Unique.new(Node { v = 0, next = null })\n    for i in 1..4 {\n        head = Unique.new(Node { v = i, next = head })\n    }\n    println(head.v)\n";
    assert_eq!(low(list), NONE);
}

#[test]
fn a_move_and_a_later_use_in_one_statement_is_caught() {
    assert_eq!(low_p("    println(two(p, p))\n"), moved());
    assert_eq!(low_p("    println(eat(p) + p.x)\n"), moved());
    assert_eq!(low_p("    println(p.x + eat(p))\n"), NONE);
}

#[test]
fn a_receiver_stays_borrowed_while_the_arguments_are_evaluated() {
    assert_eq!(low_p("    p.set(P { x = eat(p) })\n"), moved());
    assert_eq!(low_p("    p.set(P { x = p.x })\n"), NONE);
}

// -- What borrows ------------------------------------------------------------------------------------------------------------

#[test]
fn a_move_inside_println_a_comparison_or_a_string_is_still_a_move() {
    assert_eq!(low_p("    println(eat(p))\n    println(eat(p))\n"), moved());
    assert_eq!(low_p("    let a = eat(p) == 1\n    println(eat(p))\n"), moved());
    assert_eq!(low_p("    println($\"{eat(p)}\")\n    println(eat(p))\n"), moved());
}

#[test]
fn printing_and_comparing_borrow() {
    let body = "    println(h.data.x)\n    let same = h == h\n    println(look(&h))\n    let g = h\n";
    assert_eq!(low_h(body), NONE);
}

#[test]
fn a_moved_value_cannot_be_borrowed() {
    assert_eq!(low_p("    let q = p\n    println(peek(&p))\n"), moved());
}

// -- Loops, branches and patterns --------------------------------------------------------------------------------------------

#[test]
fn a_loop_condition_runs_on_every_turn() {
    assert_eq!(low_p("    while eat(p) > 0 {\n        println(1)\n    }\n"), moved());
}

#[test]
fn a_move_on_one_path_counts_after_the_branches_meet() {
    assert_eq!(low_h("    if h.n > 0 {\n        let a = h.data\n    }\n    println(h.data.x)\n"), moved());
    let both = "    if h.n > 0 {\n        let a = h.data\n        h.data = Unique.new(P { x = 5 })\n    }\n    println(h.data.x)\n";
    assert_eq!(low_h(both), NONE);
}

#[test]
fn a_move_in_a_match_arm_written_as_an_expression_is_seen() {
    assert_eq!(low_h("    match h.n {\n        0 => println(eat(h.data)),\n        _ => println(0),\n    }\n    println(h.data.x)\n"), moved());
    // The arms do not follow each other.
    assert_eq!(low_p("    match 1 {\n        0 => println(eat(p)),\n        _ => println(eat(p)),\n    }\n"), NONE);
}

#[test]
fn names_bound_by_a_pattern_move_like_any_other() {
    assert_eq!(low_h("    let { data, n } = h\n    println(eat(data))\n    println(eat(data))\n"), moved());
    assert_eq!(low_h("    let { data, n } = h\n    println(h.n)\n"), moved());
}

// -- Not owned ----------------------------------------------------------------------------------------------------------------

#[test]
fn nothing_moves_out_through_a_reference() {
    for body in ["let a = h.data\n", "println(eat(h.data))\n", "let a = h.data.take()\n"] {
        let f = format!("@tier(low)\nfn run(h: &H) void {{\n    {body}}}\n");
        assert_eq!(codes(&f), vec!["MOVE-003"], "{body}");
    }
    let f = "@tier(low)\nfn run(h: &mut H) Unique<P> {\n    return h.data\n}\n";
    assert_eq!(codes(f), vec!["MOVE-003"]);
    assert_eq!(messages(f), vec!["cannot move `h.data` out of a reference".to_string()]);
}

#[test]
fn an_optional_field_is_move_only_too() {
    let f = "@tier(low)\nfn run(n: &Node) void {\n    let rest = n.next\n}\n";
    assert_eq!(codes(f), vec!["MOVE-003"]);
    let owned = "    let h = Node { v = 1, next = null }\n    let a = h.next\n    let b = h.next\n";
    assert_eq!(low(owned), moved());
    let read = "@tier(low)\nfn run(n: &Node) int {\n    if n.next == null {\n        return n.v\n    }\n    return 0\n}\n";
    assert_eq!(codes(read), NONE);
}

#[test]
fn nothing_moves_out_of_an_element() {
    let f = "@tier(low)\nfn run(xs: List<V>) void {\n    let v = xs[0]\n}\n";
    assert_eq!(codes(f), vec!["MOVE-003"]);
    let read = "@tier(low)\nfn run(xs: List<V>) void {\n    println(xs[0].a)\n}\n";
    assert_eq!(codes(read), NONE);
}

#[test]
fn reading_and_borrowing_through_a_reference_is_fine() {
    let f = "@tier(low)\nfn run(h: &H) int {\n    println(h.data.x)\n    println(peek(&h.data))\n    return h.n + h.data.x\n}\n";
    assert_eq!(codes(f), NONE);
}

#[test]
fn only_free_low_functions_are_checked() {
    assert_eq!(codes("fn run() void {\n    let s = V { a = 1 }\n    let t = s\n    println(s.a + t.a)\n}\n"), NONE);
}

#[test]
fn a_method_cannot_be_called_on_a_moved_value() {
    let f = "@tier(low)\nfn run() void {\n    let p = Unique.new(P { x = 1 })\n    let q = p\n    println(p.get().x)\n}\n";
    assert_eq!(codes(f), moved());
    let s = "@tier(low)\nfn run() void {\n    let h = Meter { n = 1 }\n    let g = h\n    println(h.read())\n}\n\nstruct Meter {\n    n: int\n\n    @tier(low)\n    fn read(self) int { return self.n }\n}\n";
    assert_eq!(codes(s), moved());
}

#[test]
fn the_prelude_hasher_is_still_usable_after_it_is_passed_to_hash() {
    let f = "@derive(Hash, PartialEq, Eq)\nstruct K {\n    a: int\n}\n\n@tier(low)\nfn run() u64 {\n    let k = K { a = 1 }\n    let h = Hasher.new()\n    k.hash(h)\n    return h.finish()\n}\n";
    assert_eq!(codes(f), NONE);
}

// -- A field read through `&` has its type -----------------------------------------------------------------------------------

#[test]
fn a_field_read_through_a_reference_is_typed() {
    assert_eq!(codes("fn run(p: &P) void {\n    let s: string = p.x\n}\n"), vec!["TYPE-101"]);
    assert_eq!(codes("fn run(p: &P) int {\n    return p.x + 1\n}\n"), NONE);
}

// -- Rules the mutation pass found unpinned --------------------------------------------------------------------------------

#[test]
fn a_new_whole_value_revives_every_part() {
    let body = "    let a = h.data\n    h = H { data = Unique.new(P { x = 1 }), other = Unique.new(P { x = 2 }), n = 3 }\n    println(h.data.x)\n";
    assert_eq!(low_h(body), NONE);
}

#[test]
fn writing_through_a_moved_value_is_a_use_of_it() {
    assert_eq!(low_p("    let q = p\n    deref p = P { x = 2 }\n"), moved());
}

#[test]
fn a_name_bound_again_on_every_turn_starts_fresh() {
    let short = "    for i in 0..3 {\n        q := Unique.new(P { x = i })\n        println(eat(q))\n    }\n";
    assert_eq!(low(short), NONE);
    let each = "@tier(low)\nfn run(xs: List<V>) void {\n    for v in xs {\n        let w = v\n    }\n}\n";
    assert_eq!(codes(each), NONE);
}

#[test]
fn a_move_in_a_one_line_branch_is_seen() {
    assert_eq!(low_h("    if h.n > 0 then println(eat(h.data))\n    println(h.data.x)\n"), moved());
}

#[test]
fn a_value_lent_to_a_call_cannot_be_moved_by_another_argument() {
    let calls = |body: &str| {
        codes(&format!(
            "@tier(low)\nfn both(h: &H, n: int) int {{\n    return h.n + n\n}}\n\n@tier(low)\nfn eat_h(h: H) int {{\n    return h.n\n}}\n\n@tier(low)\nfn run() void {{\n{H}{body}\n}}\n"
        ))
    };
    assert_eq!(calls("    println(both(&h, eat_h(h)))\n"), moved());
    assert_eq!(calls("    println(both(&h, eat(h.data)))\n"), moved());
    assert_eq!(calls("    println(both(&h, h.n))\n"), NONE);
    assert_eq!(calls("    println(both(&h, 1) + eat_h(h))\n"), NONE);
}

#[test]
fn a_match_moves_its_subject_only_when_an_arm_binds() {
    assert_eq!(low_h("    match h {\n        _ => println(1),\n    }\n    let g = h\n"), NONE);
    assert_eq!(low_h("    match h {\n        H { data, n } => println(n),\n    }\n    let g = h\n"), moved());
}
