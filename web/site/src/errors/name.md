# Name resolution (NAME)

Name resolution connects every name to its definition: variables, functions, types, imports, `self`, constants and statics.

Every example below was compiled with the real `ubel` binary, and the output shown is exactly what it printed. Entries marked *no verified example yet* come from the compiler's diagnostics registry (`docs/DIAGNOSTICS_RULES.md`) but could not be reproduced from ordinary source when this page was written; the registry text is given as is.

## Name resolution

### NAME-001

**UndefinedName** — `` undefined name `x` ``

A name is used that no `let`, parameter, function, type or import in scope defines. This includes a type written anywhere: an annotation, a field, a return type, a type argument, a cast or an `impl` target. When a close match exists, the diagnostic adds `did you mean ...?`.

In the arguments of an `impl` or `extend` target, an undeclared name leaves that position open: `extend List<T>` covers every list, and `T` names the element inside the block.

<!-- ubel-test: error NAME-001 -->
```ubel
fn main() {
    let total = count + 1
}
```

```text
>>> error[NAME-001]: undefined name `count`
  --> 2:17
    |
  2 |     let total = count + 1
    |                 ^^^^^
<<<
```

**Fix:** Define the name before use, import it, or fix the spelling.

### NAME-002

**DuplicateDefinition** — `` `x` is already defined in this scope ``

A second definition of the same name in one scope. A secondary note points at the first definition.

<!-- ubel-test: error NAME-002 -->
```ubel
fn main() int {
    let x = 1
    let x = 2    // ERROR: `x` is already defined in this scope
    return x
}
```

```text
>>> error[NAME-002]: `x` is already defined in this scope
  --> 3:5
    |
  3 |     let x = 2    // ERROR: `x` is already defined in this scope
    |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
  ~> note: first defined here
    --> 2:5
      |
    2 |     let x = 1
      |     ^^^^^^^^^
  <~
<<<
```

**Fix:** Rename one of them. A `let` in an inner block may shadow an outer name; two in the same block may not.

### NAME-003

**UnresolvedImport** — `` cannot resolve import path `x` ``

A `summon` path names nothing. Under `std` that is a member the module does not have, a module that does not exist, or a module path with no member. Elsewhere it is a path with no file for it under the entry file's directory (`a.b` is `a/b.ubl`; the case of each letter must match). A `from` with a bad module path is one report however many names follow it, and the names are still declared, so their uses add no `undefined name`.

<!-- ubel-test: error NAME-003 -->
```ubel
summon std.collections.Frobnicate

fn main() void {
    println("hello")
}
```

```text
>>> error[NAME-003]: cannot resolve import path `std.collections.Frobnicate`
  --> 1:1
    |
  1 | summon std.collections.Frobnicate
    | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
<<<
```

**Fix:** Check the path against the names the compiler provides: `std.collections` (`List`, `Dictionary`, `Set`, `Queue`, `Stack`, `InlineList`), `std.memory`, `std.io`, `std.debug`, `std.math` and `std.convert`. Importing a builtin is optional, since every one is available without a `summon`.

### NAME-004

**UnresolvedPathSegment** — `` no member `seg` in `resolved-so-far` (while resolving `full-path`) ``

A dotted path resolved up to a point, and the next segment is not a member of what it resolved to. For example, `from a.b summon C` or `b.C` when module `a.b` declares no `C`.

*No verified example yet.*

**Fix:** Check the segment's spelling and the path before it.

### NAME-005

**SelfOutsideMethod** — `` `self` can only be used inside a method body ``

`self` appears in a function that is not a method.

<!-- ubel-test: error NAME-005 -->
```ubel
fn broken() int {
    return self.value    // ERROR: `self` is not valid here
}
```

```text
>>> error[NAME-005]: `self` can only be used inside a method body
  --> 2:12
    |
  2 |     return self.value    // ERROR: `self` is not valid here
    |            ^^^^
  ~> help: move this code into a method that takes `self` as a parameter
  <~
<<<
```

**Fix:** Move the code into a method whose first parameter is `self`.

### NAME-006

**UnresolvedTypeParam** — `` unknown type parameter `x` ``

A type parameter name is used that the enclosing declaration does not declare.

*No verified example yet.*

**Fix:** Declare it in the `<...>` list, or fix the name.

### NAME-007

**AssignToConst** — `` cannot assign to constant `x` ``

A `const` is initialised once and cannot be assigned, with `=` or a compound operator. A local `let` that shadows the constant's name stays assignable.

<!-- ubel-test: error NAME-007 -->
```ubel
const LIMIT: int = 5

fn main() void {
    LIMIT = 6
    println($"{LIMIT}")
}
```

```text
>>> error[NAME-007]: cannot assign to constant `LIMIT`
  --> 4:5
    |
  4 |     LIMIT = 6
    |     ^^^^^
  ~> help: constants are initialized once; use a `let` binding if the value needs to change
  <~
<<<
```

**Fix:** Use a `let mut` binding if the value must change.

### NAME-008

**StaticInConst** — `` a constant cannot read the static `x` ``

A `const` is evaluated once at startup, so it cannot depend on a mutable global's current value. A `static` initialiser reading a const or another static is fine.

<!-- ubel-test: error NAME-008 -->
```ubel
static BASE: int = 4
const DOUBLE: int = BASE * 2

fn main() void {
    println($"{DOUBLE}")
}
```

```text
>>> error[NAME-008]: a constant cannot read the static `BASE`
  --> 2:21
    |
  2 | const DOUBLE: int = BASE * 2
    |                     ^^^^
  ~> help: make the other item a `const` too, or initialize this value from a `static`
  <~
<<<
```

**Fix:** Make the other item a `const` too, or initialise this value from a `static`.

### NAME-009

**InitializationCycle** — `` initialization cycle among `a`, `b` `` (or `` `x` depends on itself while it is being initialized `` for one item)

A `const` or `static` is evaluated once, before `main`, so one that depends on itself, directly or through other initializers, has no value to start from. The check also follows the top-level functions an initializer calls. Each separate cycle is one report, naming the items on it. It is conservative about a function that names the item on a branch that never runs, and it does not follow a method called with dot syntax, a function value or a trait object. A cycle through one of those stops the program when it starts.

<!-- ubel-test: error NAME-009 -->
```ubel
const A: int = B + 1
const B: int = A + 1

fn main() void {
    println($"{A}")
}
```

```text
>>> error[NAME-009]: initialization cycle among `A`, `B`
  --> 1:1
    |
  1 | const A: int = B + 1
    | ^^^^^^^^^^^^^^^^^^^^
  ~> note: `B` is on the cycle
    --> 2:1
      |
    2 | const B: int = A + 1
      | ^^^^^^^^^^^^^^^^^^^^
  <~
  ~> help: break the cycle: initialize one of the items from a literal, or compute it inside a function that runs after startup
  <~
<<<
```

**Fix:** Break the cycle: initialise one of the items from a literal, or compute it inside a function that runs after startup.

### NAME-010

**PrivateItem** — `` `x` is private to module `m` ``

An item, field or method without `pub` was used from another module. Building a struct that has a private field counts, because a struct literal sets every field.

*Needs two files.*

```text
>>> error[NAME-010]: `Account.secret` is private to module `lib`
  --> main.ubl:6:23
```

**Fix:** Mark the item `pub` in the module that declares it, or ask that module for the value through a public function.

### NAME-011

**PackageMismatch** — `` `package a.b` does not match this file, which is module `c` ``

A `package` line names a different module than the file's path.

<!-- ubel-test: error NAME-011 -->
```ubel
package some.other.module

fn main() {
}
```

**Fix:** Write the module the file is, or remove the line.

### NAME-012

**AmbiguousImport** — `` `a.b.c` names both the module `a.b.c` and the item `c` of module `a.b` ``

A dotted `summon` path could mean either of two things.

*Needs three files.*

**Fix:** Rename the file or the item.

### NAME-013

**ModuleNotAnItem** — `` `m` is a module, not a value or a type ``

A summoned module was used on its own.

*Needs two files.*

**Fix:** Name one of its items, as in `m.item`, or summon that item by name.

### NAME-014

**TraitNotInScope** — `` `m` is a method of trait `T`, which is not summoned here ``

A method a type has from a trait was called with dot syntax in a module where the trait is not in scope. Summoning the module that declares the trait is not enough.

*Needs two files.*

```text
>>> error[NAME-014]: `area` is a method of trait `Area`, which is not summoned here
  --> main.ubl:4:23
  ~> help: add `from lib summon Area`
```

**Fix:** Summon the trait by name, or call the method through the trait, as in `lib.Area.area(value)`.
