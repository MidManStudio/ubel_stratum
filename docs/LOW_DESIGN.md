# The LOW ownership model (D32)

Status: **DECIDED by the owner on 2026-12-15 (chat 16), all of it provisional.** Slices S1, S2, S3a, S3b1, S3b2, S4a, S4b and S4c1 are built; S4c2, S5 and S6 are not.
This page is the design of roadmap item B3 (docs/LLVM_ROADMAP.md): how LOW makes, holds and frees values. It follows
the owner's choices, one question at a time, and lists the small decisions made along the way so they can be
overruled. Where this page and an older note disagree, this page is newer.

## 1. The decisions

| # | Question | Owner's answer | Not chosen |
|---|----------|----------------|------------|
| D32.1 | What is a struct in LOW? | **The Rust model.** A plain struct is a value on the stack (copied or moved, nothing to free). Only `Unique<T>` goes on the heap: malloc, freed at scope end, a move transfers it. | A heap pointer like HIGH and MID, freed at scope end. A Zig-style explicit allocator. |
| D32.2 | When does a LOW struct copy instead of move? | **Opt-in.** A struct moves by default. `@copy` on its declaration makes it copy. `@copy` is rejected on a struct that holds a `Unique` (two owners would mean a double free). | Automatic copying of plain data (recommended second). Everything moves, nothing copies. |
| D32.3 | How is a `Unique<T>` freed? | **Automatically at scope end**, like Rust's drop. Every exit path (end of block, `return`, `break`, `continue`) frees the live owners and skips the ones that were moved out. | An explicit `p.free()` with sema rejecting leaks. |
| D32.4 | May a `Unique<T>` block hold pointers into the GC heap? | **Hybrid.** The block is scanned by the collector only when `T` holds a GC reference (using `T`'s pointer mask). A block of pure data is not scanned and pays nothing. | Closed world, no GC references inside a `Unique` (this was recommended). Every block scanned. |
| D32.5 | How does LOW read or move the whole value out of a `Unique<T>`? | **Both spellings.** `*p` / `deref p` and the methods `p.get()`, `p.take()`, `p.set(v)`. | Only one of the two. Fields and methods only. |

The build order the owner chose: **S1 with these docs in one delivery** (this page is part of it).

### Small decisions made while designing (for the owner to overrule)

* A GC object (a HIGH or MID struct field, a list element) may not hold a `Unique`: the collector has no finalizers, so
  nothing could free the block. The native build enforces it: a `Unique` struct field or enum payload is refused.
* HIGH and MID may borrow a `Unique` but not take one by value, so every drop runs in LOW code. The native build refuses a
  `Unique` held outside a `@tier(low)` function.
* A value moved on only some paths gets a one-byte drop flag. An explicit `drop(p)` frees early.
* Nothing is freed on a panic: `ubel_panic` exits the process, there is no unwinding.
* The attribute is spelled `@copy`. It already parses: sema and the interpreter accept it as an ignored attribute.
* `Unique<List<int>>` stays legal in sema (MEMORY_MODEL.md section 9, open decision 5), but LOW cannot make that list
  (TIER-009), so it can only arrive as a parameter until LOW has a list of its own.

## 2. What was checked in chat 16 (real runs of `ubel check`, `ubel run`, `ubel build`)

* `Unique.new(P { x = 1, y = 2 })` in a LOW function: sema accepts it and the interpreter reads and writes fields through
  it (`p.x`, `p.y = 5`) and through a `&mut Unique<P>` parameter. **The older note that the interpreter panics on a
  field read through a `Unique` is stale.**
* `*q` on a `Unique<int>` is rejected by sema (`TYPE-114`: `*` needs a `&T`). So today the whole value inside a `Unique`
  cannot be read or moved out. D32.5 is the fix; it is a change in `type_infer.rs` and the interpreter (shared core).
* A use after a move of a `let`-bound `Unique` passed to a function is caught (`MOVE-001`). Move checking covers
  `let`-bound locals only: not parameters, values that come back from a call, or fields.
* A plain `let b = a` on a LOW struct is accepted by sema and the interpreter aliases (`b.x = 9` changes `a.x`). D32.2
  needs the move checker extended to plain struct locals and parameters (S2).
* `@copy` on a struct parses and is ignored by sema, the interpreter and the emitter.
* The emitter refused every LOW allocation before S1; a struct is "a pointer to an object" in every tier (`Ty::Struct`).
* Recorded in earlier chats and not measured again: a LOW call costs 0 to 0.4 ns; LOW malloc/free ran from about parity
  to 1.7x slower than the GC heap when little data stays live, and 1.4x to 2.4x faster with a 6.4 MB live set.

## 3. Slice S1 (built): struct values on the stack, emitter only

A struct value stays **a pointer to an object**, as in HIGH and MID, so field reads and writes are the same code. What
changes is where the object lives.

* **A struct literal in a LOW function** is a slot in that function's stack frame: an `alloca %struct.Name, align 16` in
  the **entry block** (so a literal in a loop reuses one slot and the stack does not grow). Nothing is allocated and the
  GC is not involved. Pointers the struct holds to GC objects (strings) are found by the collector's stack scan.
* **A LOW function that gives a struct back** takes the object as a hidden first parameter, `ptr %sret`, provided by its
  caller. `return v` copies the struct (`llvm.memmove`, the size from the struct's `@ubel_sz.Name` helper) into it and
  returns it. The callee's own frame is gone when it returns, so it cannot hand out a pointer into it.
* **The caller provides the object** according to its own tier: a GC object with the struct's pointer mask when HIGH
  calls (so a string field is traced), the caller's arena when MID calls, a slot of its own frame when LOW calls.
  Functions that are not LOW, and LOW functions that give back anything else, are emitted exactly as before.
* **Arguments** are passed as the pointer, as for every struct: a callee that writes a field of its parameter changes the
  caller's object, which is what the interpreter does.

### What S1 refuses, and why

Each refusal closes a way for a pointer into a frame slot to outlive that slot, or to be seen after the slot is reused by
the next iteration of a loop. All three say "not supported yet" and name the move rules as the reason.

| Refused | Why |
|---------|-----|
| Assigning a struct value in a LOW function (`p = q`, `o.f = q`, `xs[i] = q`) | The destination would hold a pointer to a slot that a loop reuses. A copy or a move into the destination is what the move rules (S2) define. |
| A struct-typed field in a LOW struct literal | The inner value would be another slot of this frame, and the outer one may be copied out to the caller with a shallow copy. |
| A LOW closure that gives back a struct | A closure has no slot from its caller to give it back in. |

Still refused as before: a LOW enum literal, a string built with `+`, a list, `push`, a capturing closure, `Unique.new`.

### Known differences from the interpreter until S2

* A LOW function that gives back a struct gives back a **copy** natively, the interpreter gives back the same object.
  Observable from HIGH: after `let c = same(a)` with `fn same(a: V) V { return a }`, writing `c.x = 9` leaves `a.x` alone
  natively and changes it in the interpreter. Under D32.2 `return a` moves `a`, so the difference is a use of a moved
  value; S2 makes sema say so for LOW callers. HIGH callers are not move-checked, so S2 also has to decide what a HIGH
  caller may do with a struct it passed to a LOW function by value (open question, see section 5).
* `63_low_struct.ubl` uses `bump(a)` (a LOW function writing a field of its parameter) and `pick` (returning a parameter).
  Both show S1's reference behaviour and will change with S2; the example avoids reading a value after it was passed on.
* Nested struct values in LOW are the second refusal above: a struct that contains another struct by value is not
  available in LOW until the move rules say how it is copied.

### Why it is believed safe (the three facts it rests on)

1. A pointer to a frame slot never outlives the function that owns the slot: a return copies into the caller's object.
2. Nothing stores a frame pointer anywhere that outlives the iteration or the call: struct assignment, struct-typed
   fields, list pushes (refused in LOW), capturing closures (refused in LOW) and closure results are all refused.
3. LOW calls only LOW (TIER-005), so a frame pointer is only ever seen by LOW code, except through the copy in `%sret`.

If C could call back into Ubel, or another thread could run Ubel code while a LOW function holds frame pointers, fact 3
would need to be looked at again (the same assumption D31 makes; slice 5 of the FFI plan is where it could break).

## 4. The plan (each step one tarball and one patch, applied before the next)

| Step | What | Touches |
|------|------|---------|
| S1 | LOW struct values on the stack, result slots, the three refusals, this page | emitter only (`crates/ubel_llvm`), docs. **Built.** |
| S2 | `@copy` read by sema; move checking for plain LOW struct locals, parameters and results (closing the `let b = a` gap); the interpreter copies `@copy` structs in LOW code; lifts the first two refusals where the rules allow | **shared core** (sema `move_check`, interpreter): ask the owner first |
| S3a | The move checker finds every `Unique<T>` by its inferred type (a by-value parameter, a call result), and a field read or an index is not a move | **shared core** (sema `move_struct`, `move_facts`). **Built.** |
| S3b1 | `*p`, `deref p = v`, `p.get()`, `p.take()` and `p.set(v)` on a `Unique<T>`: typed by sema, run by the interpreter, known to the move checker | **shared core** (sema `type_infer` and `move_facts`, interpreter). **Built.** |
| S3b2 | `Unique.new`, malloc and automatic drop at scope end (a one-byte drop flag per owner) for a pure-data `T`, and the five operations above, natively | emitter. **Built.** |
| S4a | Moves by place: partial moves as in Rust; nothing moves out of a reference or an element | sema. **Built.** |
| S4b | Drop code and partial moves for a struct that holds a `Unique` | emitter, interpreter. **Built.** |
| S4c1 | Optional `Unique` fields in `check` and `run`: `&Unique<T>` where `&T` is expected, `&n.next` as an optional reference, `take()` leaving `null` | sema, interpreter. **Built.** |
| S4c2 | The same natively (lists, trees), with a long chain dropped in a loop, not by recursion | emitter |
| S5 | Scanned blocks for a `T` that holds GC references: an intrusive registry (the global-root array is append-only and has no remove) | runtime, emitter |
| S6 | The LOW binary-trees benchmark (manual track). Needs optionals as struct fields in the emitter, a known limit | emitter |

### S2a (built, chat 16): `@copy` is checked

Decided by the owner on the way into S2 (all provisional): when HIGH or MID passes a struct by value into a LOW function, a
`@copy` struct is copied at the boundary and any other struct is aliased (moved, the caller's later use is not checked); what
a `@copy` struct may contain is Rust's rule for Copy; and the move checker will recognise a struct value by its inferred
type (S2b), not by syntax as it does for `Unique` today.

S2a is the first step and changes nothing for a program without `@copy`. A new pass, `sema/copy_check.rs`, reports `MOVE-002`
(`CopyFieldNotCopy`) once for each field of a `@copy` struct whose type is not Copy. Allowed: numbers, `bool`, `char`, shared
references (`&T`), `Ptr<T>`, other `@copy` structs, and tuples, arrays and optionals of those. Refused: `string`, lists and the
other collections, `Unique`, `Shared`, `SyncShared`, enums, closures and function values, `&mut`, slices, tasks, a struct that is
not itself `@copy`, and a name the pass cannot see to be Copy (a generic parameter, an alias). Small decisions, for the owner to
overrule: a `string` is refused because Rust's `String` is not Copy (the interpreter shares strings, so allowing them would be
harmless); an enum is refused until enums get a marker; `Ptr<T>` is allowed because a raw pointer is Copy in Rust; `Handle<T>` is
not allowed because nothing says it is Copy; only top-level structs are looked at, `@copy` on anything but a struct is ignored
like any other attribute, and the check needs no inferred types (it reads the declarations).

### S2b (built, chat 16): struct values move in LOW

The move checker now tracks, in every free LOW function, the locals and by-value parameters whose inferred type is a struct that is not `@copy`, next to the `Unique` locals it tracked before. A bare use of one (`let b = a`, `f(a)`, `return a`, a struct literal field) moves it, and any later use is MOVE-001, with its own hint (`MoveError::StructUseAfterMove`): borrow it, mark the struct `@copy`, or assign a fresh value. A field read (`a.x`) is a plain read, not a move, but a read after a move is a use of a moved value (`MoveFacts::read_at`). HIGH and MID functions are not checked.

How: `move_check::check_program_typed(program, &ctx)` is the new entry point (`check_program` is unchanged and still used by the unit tests); `sema/move_struct.rs` reads `SemaContext::binding_types` (a parameter by its span, a `let` by its statement) and the program's `@copy` names; `move_facts::collect_with_extra` tracks the names it returns. The recognition is type-driven, as the owner chose; the tracking itself is by name, like `Unique`: a name is only tracked if every binding of it in the function is a move-only struct, so a shadowed name is left alone.

Known gaps (under-approximations, never a rejected safe program): a name that a pattern, a loop variable or a closure parameter also binds is not seen; a closure body is not descended (a capture is not a move); a move out of a field is not tracked (nested value structs are not available in LOW yet); `&a` of a moved value is not flagged (as for `Unique`); a method call on a struct local whose name is neither builtin nor user-defined counts as a read. The emitter now also accepts `@copy` on a struct (it refused every attribute on a struct) and the attribute means nothing there yet: copying comes with S2c (the interpreter) and S2d (the emitter), so until then a `@copy` struct still aliases in both. `63_low_struct.ubl` marks `V` `@copy` because its `driver` uses a struct more than once.

### S2c and S2d (built, chat 16): `@copy` structs are copied

Where a `@copy` struct is copied (the same in the interpreter, S2c, and in the native build, S2d): when it is passed into a LOW function (so also from HIGH or MID, the boundary the owner chose); when a LOW function gives one back; when one is bound with `let` (or `:=`) inside a LOW function; and when one is assigned to a local variable inside a LOW function. HIGH and MID code keeps sharing. A struct that is not `@copy` is never copied (it is aliased, and the caller's later use is not checked, as the owner chose). A nested `@copy` struct is copied with its parent.

Interpreter: `Interpreter::copy_structs` holds the `@copy` names (from the declarations) and `in_low` is true while a LOW body runs. `copy_if_copy_struct` (new file `eval/copy_value.rs`) copies the field map, recursing into nested `@copy` structs and cloning everything else; it is not `Value::deep_clone`, which would also copy what a reference points at. It is applied in `run_function` (the arguments in and the result out, for a LOW callee), at `let` and at plain assignment while `in_low`.

Native: `StructInfo::is_copy`; `copy_struct_value` copies into a fresh frame slot (an entry-block `alloca` and `llvm.memmove`) for an argument to a LOW function, from any tier, and for `let` and `:=` in LOW unless the value is a struct literal or a call result (which already has a slot of its own). Assigning a `@copy` struct to a local variable in LOW is now allowed and copies the bytes into the variable's slot: the first S1 refusal, lifted for exactly that case, which is safe because every `@copy` local owns its slot (a parameter is copied at the call, a `let` is copied or fresh). The other assignment cases (a field, a list element, a struct that is not `@copy`) are still refused. A struct given back goes through `%sret` as since S1.

The S1 difference for a returned struct is gone for a `@copy` struct (both copy); for any other struct it remains (native copies, the interpreter returns the same object). `run_method` (struct methods) is not changed. `63_low_struct` and the new `64_low_copy` check at both widths that the interpreter and the native build agree.

### S3a (built, chat 17): a `Unique` is found by its type

Decided by the owner on 2026-12-20 (provisional): close the move checker's `Unique` gaps first and build the emitter's `Unique.new`, malloc and drop after (S3b), over building the emitter first and refusing the shapes sema cannot see, and over emitter first with the gaps closed right after.

Why first. Once S3b frees a `Unique` at scope end, a program that moves one twice is a double free and a program that reads it after the move is a use after free. A drop flag in the emitter stops the double free at run time; nothing stops the read, so sema has to see every owner. Real runs of `ubel check` on master 92e2089, before the change: a `let`-bound `Unique` moved twice, or moved on one branch and read afterwards, was MOVE-001 (the analysis is a may-analysis, so a value that might be moved cannot be used); a `Unique<P>` **parameter** moved twice and a `Unique<P>` that **came back from a call** moved twice were both accepted. A second, older bug turned up in the same runs: reading two fields of a `Unique` local (`let a = p.x` then `let b = p.y`) was MOVE-001, because a field read counted as a move.

What changed (core only, nothing in the emitter): `move_struct::move_only_locals` now returns two sets, the move-only structs of S2b and the locals and by-value parameters whose inferred type is `Unique<T>` (`SemaType::Unique`), and `move_facts::collect_with_tracked` tracks both. A name is tracked as one kind only if every binding of it in the function is that kind, so a name that is also something else is left alone. For every tracked name, whichever rule found it (the old syntactic one for a `let` or the new typed one), a field read (`p.x`) and an index (`xs[i]`) are plain reads, not moves (a read after a move is still a use of a moved value), and a comparison, an interpolated string and the arguments of `println` borrow. A field write was never a move. A `&Unique<T>` or `&mut Unique<T>` parameter is a reference and is never tracked, and `Shared<T>` clones instead of moving, so it is not tracked either. A method call on a `Unique` whose name is neither a builtin instance method nor user-declared still consumes it, as before (S3b needs that for consuming methods). The diagnostic is MOVE-001 with the `Unique` hint.

Small decisions, for the owner to overrule: a field read, an index, a comparison, an interpolated string and `println` treat a `Unique` like a struct (as Rust does, they take a reference), which is also what fixes the false positive above; recognition is by name and only in free LOW functions, as for structs; `collect_with_extra` was folded into the new `collect_with_tracked`.

Known gaps, all under-approximations (a safe program is never rejected, a bad one can slip through), so S3b must not rely on sema for them: a `Unique` that a pattern, a loop variable or a closure parameter binds; a closure body (a capture is not a move); a move out of a field (`let a = h.u`) and a `Unique` held in a struct field (S4); a move inside an `if`, `match` or block used as an expression (those are not descended); `&p` of a moved value; and a method call whose name is neither a builtin instance method nor user-declared, which counts as a bare use of its receiver.

### S3b (chat 18): the decisions, and S3b1 (built)

Decided by the owner on 2026-12-20 (provisional), one tappable question each: (1) a `Unique` that is moved on only some paths is freed with a one-byte drop flag per owner (what Rust does; my recommendation), over refusing it and over freeing it at the end of the other branches; (2) `p.take()` consumes `p`: it gives the value out, frees the block, and `p` counts as moved (Rust's move out of a box), over an empty `p` that `set` refills and over leaving `take` out of S3b; (3) the emitter refuses the `Unique` moves that sema cannot see (a closure, a pattern, a field, a move inside an `if`, `match` or block used as an expression; my recommendation), over trusting sema and over extending sema first; (4) `Unique.new` may hold a scalar, a `@copy` struct or any pure-data struct, a struct with no GC reference and no `Unique` in it (a struct that holds a `Unique` waits for S4).

S3b is split in two to keep each delivery small. S3b1 is the shared core and the interpreter, built here: nothing in the emitter changed, so the native build still refuses a `Unique` (S3b2). A real run of `ubel check` on master fe49c97, before the change: `*p` on a `Unique` was TYPE-114.

What changed. Sema (`type_infer.rs`): `*p` and `deref p` of a `Unique<T>` is the `T`, and `unique_builtin_method` types the three methods: `get` and `take` give the `T`, `set` takes a `T` and gives nothing (a wrong argument count is TYPE-102, a wrong type TYPE-101). A method the owned struct declares itself with one of these names wins, and a `Unique<List<T>>` keeps the list's own `get` and `set`. Move checker (`move_facts.rs`): `*p`, `p.get()` and `p.set(v)` read the owner and do not move it (a read after a move is MOVE-001), and `p.take()` consumes it, as any method name that is not a builtin one did already. Interpreter (`eval/expr.rs`): `*p`, `p.get()` and `p.take()` give the owned value; `deref p = v`, `deref p += v` and `p.set(v)` put a new value in the variable that holds the `Unique`.

Small decisions, for the owner to overrule: S3b is split in two; as a statement `*p = v` is written `deref p = v`, because a line that starts with `*` continues the line above as a product (a fact of the grammar, not changed here); `set` and `deref p = v` work only on a `Unique` held in a plain local variable or parameter (through a struct field the run stops with a message; a `Unique` in a field is S4); `get`, `take` and `set` are not typed through a `&Unique<T>` parameter, a reference is not an owner; an explicit `drop(p)` is not part of S3b (a block end frees early) and can be added if wanted. For S3b2, pending the owner: `*p` and `p.get()` of a struct that is not `@copy` are refused natively (use `p.take()`), because in Rust that would move out of the box, and a failed `malloc` stops the program with a message.

### S3b2 (built, chat 18): the native build

A `Unique<T>` is one block from `ubel_unique_new` (`malloc`; running out of memory stops the program), holding a number, a `bool` or a struct whose fields are numbers and `bool` (a `Unique<u8>` is one byte). Its owner is a local (`let`, `:=`) or a parameter of a LOW function, and has a one-byte drop flag. The block is freed, newest owner first, at the end of the block that declared the owner, at `return`, at `break` and `continue` (also through `or return`, `or break` and `or continue`) and at the end of the function. A move (`let q = p`, an argument, `return p`, `p.take()`) clears the flag, `p = q` frees the old block first, and a `Unique` that nothing binds is freed at once. `*p` and `p.get()` give a number, or a copy of a `@copy` struct; for any other struct use `p.take()`, which copies it into a slot of the frame and frees the block. `p.x`, `p.x = v`, `deref p = v` and `p.set(v)` reach into the block.

A safety net that sema cannot give: every use of a `Unique` (a read of the block or a move) tests its flag and stops with "a Unique was used after it was moved" when sema missed a move. Since S4a sema refuses the shapes that first needed it (`p.set(eat(p))`, `s.x = take_it(s)`, `xs[eat(p)] = 1`); since S4b no program is known to reach it. The interpreter keeps the value and carries on, so the two differ only on programs that are wrong. LLVM removes the test where the flag is provably set.

Refused natively, each with a message: a `Unique` in a struct field or an enum payload; in a closure (captured, a parameter, or given back); in a function type; moved inside an `if`, `match` or `unsafe` that gives a value (a statement `if` is fine); borrowed as `&Unique<T>`; printed; held outside LOW; and a `T` that holds a reference, a string, a list or another `Unique` (S4 and S5).

`UBEL_CHECK_LEAKS` now also fails a program that exits with a block still live (exit status 3), which is how `run_equiv.sh` checks every exit path of `examples/65_low_unique.ubl`. Tests: `crates/ubel_llvm/tests/low_unique.rs`.

Small decisions, for the owner to overrule: the run-time test above comes on top of the refusals the owner chose; a failed `malloc` stops the program; there is still no `drop(p)`; `p.take()` of a struct copies it out and frees the block (it does not hand the block over).

### S4a (built, chat 19): moves by place

Owner, 2026-12-26, provisional: moving a `Unique` out of a struct field is a partial move as in Rust (over refusing it, my recommendation); `take()` on an optional `Unique` field will leave `null` (S4c).

`sema/move_paths.rs` replaces `move_check.rs`, `move_facts.rs` and `move_struct.rs` and works on places (`h`, `h.data`), by Rust's rules; its module doc and `crates/rd_parser/tests/move_paths.rs` say what is an error. Sema now types a field read through `&`, and keeps a type per expression node, because the segments of a dotted path share one span.

Small decisions, for the owner to overrule: the prelude's `Hasher` never moves (`Hash.hash` takes it by value and the caller still calls `finish`; Rust would take `&mut Hasher`); `match` moves its subject only if an arm binds a name; a destructuring `let` still moves the whole value.

Known gaps: closure bodies, and `if`, `match` and blocks used as values, are not descended; a deferred expression is checked where `defer` is written; names are not scoped. S4c1 added the `&Unique<T>` to `&T` coercion that walking a list with `&n.next` needs. (The native order of an assignment's index and value, different at the time, was fixed in S4b.)

### S4b (built, chat 19): drop code for a struct with a `Unique`

Each owning local has a stack object of its own and a tree of one-byte drop flags, one per `Unique` it owns, those inside a box included. Moving `h.data` out clears its flag only; every way out of a scope frees what the flags still hold, a block's fields before the block. A moved struct is copied where the move happens, so a later argument may give the name a new value. `&h` and a `&T` parameter borrow and drop nothing. The native build now evaluates an assignment's value before its place, as Rust and the interpreter do, and the interpreter can replace a `Unique` held in a field. Tests: `crates/ubel_llvm/tests/low_owned.rs`, `examples/66_low_owned.ubl` and `67_low_owned_edges.ubl`.

Small decisions, for the owner to overrule. Refused natively: such a struct inside a struct, enum, list, optional, function type or closure; using one that no variable holds; keeping a reference to one (`let r = &h`) or copying a borrowed one into a `Unique`; `set` or `take` through a reference. A struct may not hold a `Unique` of itself until S4c. The flag tests stay although no program is known to reach them.

Known gaps: the borrow checker does not refuse a move while a kept reference lends the value, so `ubel check` and the interpreter accept `let r = &h` followed by a move of `h` (the native build refuses to keep the reference); a call that lends and moves the same value is refused in sema. Sema accepts `h.data.set(v)` through `&H`. The sanitizer runs do not instrument the generated code, since clang wants `sanitize_address` on each function of its IR input; with it added by hand, the examples that build ran clean.

### S4c1 (built, chat 20): optional `Unique` fields in `check` and `run`

Owner, 2027-01-01, provisional: `&n.next` on a `Unique<T>?` field is an optional reference that `or` and `match` unwrap, as in Rust, with no narrowing after `!= null`; using a `null` node stays a run-time panic, which the native build is to trap with the same message; S4c comes before the borrow checker fix.

`&Unique<T>` is accepted where `&T` is expected, and `&Unique<T>?` where `&T?` is; `null` is a value of `&T?`; `or return`, `or break` and `or continue` take the `?` off a reference, and so does a `match` binding after a `null` arm (on a reference to an optional, and on an optional `Unique`); `take()` on a `Unique<T>?` moves the box out and leaves `null`; a field read through an optional `Unique` has the field's type. That last one closes a hole: `let a = cur.next` followed by `let b = cur.next` passed `ubel check`.

The interpreter needs no types for references: a run-time `&` of a `Unique` is what it owns. `take` on an optional, and `get` through a reference, are marked in `trait_call_sites` (`OPTIONAL_TAKE`, `REFERENCE_GET`), so no caller of the interpreter changed. Code: `sema/type_infer/unique_refs.rs`, `interpreter/eval/unique_ops.rs`, `crates/rd_parser/tests/unique_optional.rs`. `ubel build` still refuses all of it; that is S4c2.

Small decisions, for the owner to overrule: `take` and `set` through a reference to a `Unique` are TYPE-104, and `get` still reads; the optional `take` comes before a `take` the owned struct declares, as `Option::take` would; `take` leaves a local or an element `null` as it does a field.

Known gaps: sema does not refuse writes or a `take` through a shared `&Node` (`n.value = 5` is accepted); there is no `or <value>` (`n or 5` is read as a boolean `or`); `or return` took the next line as its value (fixed right after S4c1: a value now starts on the keyword's own line).

## 5. Open questions

* (Answered by the owner for S2: a `@copy` struct is copied at the boundary and any other struct is aliased, the caller's later use unchecked. Built in S2c and S2d.)
* Nested value structs in LOW (an inline layout, or a second slot with a deep copy): needed to lift the second refusal.
* A LOW list and a LOW string type (a byte buffer owned by a `Unique`): where `s.to_cstr()` of FFI slice 2b-2 would land.
* (Answered by S4a and S4c1: reading and borrowing such a field through `&` works, moving it out is `MOVE-003`, and `&h.data` passes where a `&T` is expected.)
* (Answered by the owner in chat 20: `return`, `or return` and `break` take a value only from their own line, because a new line ends the statement. Only these three follow that rule so far.)

## 6. Not verified

AArch64; macOS, Windows, wasm32; clang newer than 20; `-O3` and `-Os` sweeps; the whole suite in GC stress mode (only the
new example and the new tests run under `UBEL_GC_STRESS`); the formatter, the LSP and the editor grammars (nothing in
the syntax changed in S1, `@copy` is not yet known to them).
