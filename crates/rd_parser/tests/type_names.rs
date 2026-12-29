//! Every written type names something (`NAME-001`).
//!
//! The `.ubl` fixtures (`tests/fixtures/*type_names*`) show each position in
//! one program. These tests pin the rules around it: what counts as a name,
//! where a generic parameter is in scope, and that a type which used to be
//! silently unchecked is now checked.

use ubel_stratum_rd::check_source;

fn codes(source: &str) -> Vec<&'static str> {
    check_source(source).diagnostics.iter().map(|d| d.code).collect()
}

fn messages(source: &str) -> Vec<String> {
    check_source(source).diagnostics.iter().map(|d| d.message.clone()).collect()
}

#[test]
fn every_position_reports_the_name_once() {
    for source in [
        "fn main() { let x: Nope = 1 }",
        "fn f(x: Nope) { }",
        "fn f() Nope { return 1 }",
        "struct S { x: Nope }",
        "struct S { fn f(self, x: Nope) { } }",
        "enum E { V(Nope) }",
        "enum E { V { x: Nope } }",
        "const C: Nope = 1",
        "static C: Nope = 1",
        "type A = Nope",
        "fn main() { let x: List<Nope> = List.new() }",
        "fn main() { let d: Dictionary<int, Nope> = Dictionary.new() }",
        "fn main() { let x = 1 as Nope }",
        "fn main() { let s = $\"{1 as Nope}\" }",
        "fn f(x: &Nope) { }",
        "fn f(x: Nope?) { }",
        "fn f(x: (int, Nope)) { }",
        "fn f(x: fn(Nope) int) { }",
        "trait T { fn f(self) Nope }",
        "trait T { fn f(self) { let x: Nope = 1 } }",
        "impl Nope { fn f(self) { } }",
        "extend Nope { fn f(self) { } }",
        "struct S { } extend S { fn f(self, x: Nope) { } }",
        "fn main() { match 1 { Nope { a } => { }, _ => { } } }",
        "fn f(x: Unique<Nope>) { }",
    ] {
        let source = format!("{source}\n");
        assert_eq!(codes(&source), vec!["NAME-001"], "{source}");
        assert_eq!(messages(&source), vec!["undefined name `Nope`"], "{source}");
    }
}

#[test]
fn a_close_name_is_suggested() {
    let report = check_source("struct Player { }\nfn f(p: Playr) { }\n");
    assert_eq!(report.diagnostics[0].suggestion.as_deref(), Some("did you mean `Player`?"));
}

#[test]
fn names_in_scope_are_accepted() {
    for source in [
        // Declared anywhere in the file, the prelude included.
        "fn f(x: Later, o: Ordering, m: MemoryOrder) { }\nstruct Later { }",
        // Generic parameters of the function, the type, the method and the block.
        "fn f<T>(x: T) T { return x }",
        "struct S<T> { x: T\n fn g<U>(self, u: U) T { return self.x } }",
        "enum E<T> { V(T) }",
        "trait Q<T> { fn f(self, x: T) Self }",
        "struct S<T> { x: T } impl<T> S<T> { fn g(self) T { return self.x } }",
        "type Pair<T> = (T, T)",
        // Builtins that are written like declared types.
        "fn f(a: Mutex<int>, b: Channel<int>, c: Atomic<int>) { }",
        "fn f(a: Unique<int>, b: Shared<int>, c: SyncShared<int>) { }",
        "@tier(low) fn f(p: Ptr<int>) { }",
        "fn f(d: Duration, i: Instant) { }",
        // Written in full, or renamed by an import.
        "fn f(d: std.time.Duration, l: std.collections.List<int>) { }",
        "summon std.collections.List as L\nfn f(x: L<int>) { }",
        // An import that fails to resolve is reported once, not again at each use.
    ] {
        let source = format!("{source}\n");
        assert_eq!(codes(&source), Vec::<&str>::new(), "{source}");
    }
    assert_eq!(codes("summon nothing.Thing\nfn f(x: Thing) { }\n"), vec!["NAME-003"]);
}

#[test]
fn a_generic_parameter_is_only_in_its_own_scope() {
    for source in [
        "fn f<T>(x: T) { }\nfn g(x: T) { }",
        "struct S<T> { x: T }\nfn g(x: T) { }",
        "struct S { fn a<U>(self, u: U) { }\n fn b(self, u: U) { } }",
    ] {
        assert_eq!(codes(&format!("{source}\n")), vec!["NAME-001"], "{source}");
    }
    // `Self` means nothing outside a type, trait or block.
    assert_eq!(codes("fn f(x: Self) { }\n"), vec!["NAME-001"]);
}

#[test]
fn a_path_that_is_no_builtin_is_reported() {
    for (written, name) in [("std.io.Nope", "std.io.Nope"), ("game.Thing", "game.Thing")] {
        let source = format!("fn f(x: {written}) {{ }}\n");
        assert_eq!(messages(&source), vec![format!("undefined name `{name}`")], "{source}");
    }
}

/// `extend Box<T>` without `<T>` is an older form the language keeps: names in
/// the target's arguments are open, and in scope inside the block.
#[test]
fn an_undeclared_argument_of_a_target_is_open() {
    for source in [
        "extend List<T> { fn head(self) T { return self[0] } }",
        "extend Dictionary<K, V> { fn n(self, k: K, v: V) int { return self.len() } }",
        "struct Box<T> { v: T } extend Box<List<E>> { fn n(self, e: E) int { return 0 } }",
        "struct Box<T> { v: T } trait S { fn s(self) int } impl S for Box<Anything> { fn s(self) int { return 1 } }",
    ] {
        assert_eq!(codes(&format!("{source}\n")), Vec::<&str>::new(), "{source}");
    }
    // The target's own name still has to exist, and an open name ends with its block.
    for source in [
        "extend Nope<T> { fn f(self) { } }",
        "extend List<T> { fn f(self) { } }\nfn g(x: T) { }",
    ] {
        assert_eq!(codes(&format!("{source}\n")), vec!["NAME-001"], "{source}");
    }
}

// -- Types that are now checked ------------------------------------------

#[test]
fn str_is_string() {
    assert_eq!(codes("fn main() { let s: Str = 5 }\n"), vec!["TYPE-101"]);
    assert_eq!(codes("fn main() { let s: Str = \"a\"\n let t: string = s }\n"), Vec::<&str>::new());
    // A declared type of that name is the declared one.
    assert_eq!(codes("struct Str { n: int }\nfn main() { let s: Str = Str { n = 1 } }\n"), Vec::<&str>::new());
}

#[test]
fn a_builtin_written_in_full_is_that_builtin() {
    for source in [
        "fn main() { let d: std.time.Duration = 5 }",
        "fn main() { let l: std.collections.List<int> = 5 }",
        "fn main() { let m: std.sync.Mutex<int> = 5 }",
    ] {
        assert_eq!(codes(&format!("{source}\n")), vec!["TYPE-101"], "{source}");
    }
}
