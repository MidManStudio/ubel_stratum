# Modules and imports

A program can be split over several files. Each file is a **module**, named by
its path from the directory of the entry file: `game/physics.ubl` is the module
`game.physics`. `ubel check` and `ubel run` read the entry file and every module
it summons.

## A program of two files

<!-- ubel-test: skip -->
```ubel
// geometry.ubl
pub struct Point { pub x: int, pub y: int }

pub fn origin() Point {
    return Point { x = 0, y = 0 }
}
```

<!-- ubel-test: skip -->
```ubel
// main.ubl
summon geometry
from geometry summon Point

fn main() {
    let p: Point = geometry.origin()
    println($"{p.x}, {p.y}")
}
```

```text
0, 0
```

## The forms

| Form | Means |
|------|-------|
| `summon a.b` | names the module `a.b`; its items are used as `b.item` |
| `summon a.b as m` | the same, under the name `m` |
| `summon a.b.C` | brings the item `C` of module `a.b` into scope |
| `summon a.b.C as D` | the same, under the name `D` |
| `from a.b summon C` | the same as `summon a.b.C` |
| `from a.b summon [C, D as E]` | several items, each optionally renamed |
| `pub summon ...` | also passes the name on to modules that summon this one |

Imports go at the top of a file. All of them use `summon`; there is no `import`
or `use`.

Nothing of another module is in scope without a `summon`. A module's own item
may take the name of a builtin, such as `List` or `println`, and hides it in
that module only. An import may not: a name that is already an item, another
import or a builtin is [NAME-002](../errors/name.md#name-002).

The names the language provides are available without any import (see
[Built-in functions](../reference/builtins.md)). A `summon std...` path is
checked and can rename one:

<!-- ubel-test: run -->
```ubel
summon std.collections.List as L
from std.io summon [println as say]

fn main() {
    let mut xs: L<int> = L.new()
    xs.push(3)
    say(xs.len())
}
```

```text
1
```

A path that names no module and no item is
[NAME-003](../errors/name.md#name-003):

<!-- ubel-test: error NAME-003 -->
```ubel
summon nothing.here.Thing

fn main() {
}
```

## Visibility

Everything is private to its module unless marked `pub`: functions, types,
traits, constants, statics, struct fields and methods. Reaching a private one
from another module is [NAME-010](../errors/name.md#name-010). A struct with a
private field can only be built in its own module. Enum variants are as visible
as their enum, and the methods of a trait implementation as visible as the
trait.

## Across modules

- Implementations apply to the whole program: one implementation of a trait for
  a type.
- Modules may summon each other in a cycle. A cycle among constants and statics
  through their initializers is
  [NAME-009](../errors/name.md#name-009).
- Two modules may declare the same name. Diagnostics then write it as
  `module::Name`.

## Traits

A method a type has from a trait can be called with dot syntax only where the
trait is in scope: declared in the module, or summoned by name. Summoning the
module is not enough
([NAME-014](../errors/name.md#name-014)):

<!-- ubel-test: skip -->
```ubel
summon shapes                    // the module
from shapes summon Area          // the trait: its methods can now be called

fn main() {
    println(shapes.square(3).area())
}
```

No `summon` is needed for a type's own methods, for the prelude traits, on a
`dyn` value, on a value of a bounded type parameter, or for a call that names
the trait (`shapes.Area.area(s)`).

## The `package` line

The line is optional. When present it must name the module the file is
([NAME-011](../errors/name.md#name-011)):

<!-- ubel-test: error NAME-011 -->
```ubel
package some.other.module

fn main() {
}
```

`@tier`, `@cfg` and `@cfg_attr` may be written before it, and apply to the whole
file. A `@tier` there is the default for every function and method of the file;
a tier written on a function, a block or a struct still wins:

<!-- ubel-test: skip -->
```ubel
@tier(mid) package game.physics

fn step() { }                 // MID

@tier(high) fn report() { }   // HIGH
```

## Not yet

- `ubel build` compiles one file. A program of several files is refused.
- The playground checks one buffer at a time, so it reports a module summoned
  from another file as unresolved. The [language server](../tooling/lsp.md)
  reads several files.
- There are no packages: every module lives under the entry file's directory.
