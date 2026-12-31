# ubel_stratum_lsp

## Overview

`crates/lsp` builds the `ubel-lsp` binary and the `ubel_stratum_lsp`
library: a language server for `.ubl` files. It is a stub in that it does one
thing, publish the compiler's diagnostics for the programs the open documents
belong to, but the protocol plumbing, document store, position conversion and
end-to-end test are the real foundation the features will be added onto.

It is modeled on `mdix-lsp` in DixScript-Rust.

**What was taken from `mdix-lsp`:**
- The stack: `tower-lsp` 0.20 for the protocol, `tokio` as its runtime,
  `dashmap` for the shared document map, `tracing`, `tracing-subscriber`
  and `tracing-appender` for logging.
- A thin binary over a library: `src/main.rs` calls `setup_logging()` and
  `run()`, and `tower_lsp` is re-exported so a downstream crate names the
  same types.
- A `Backend` holding `Client` and `Arc<DashMap<Url, Document>>`, implementing
  `LanguageServer`.
- Analysis on `spawn_blocking`, guarded with `catch_unwind` so a compiler
  panic cannot take the server down, and dropped when a newer edit arrived
  while it ran (a revision check before publishing).
- Logging to stderr only (stdout is the protocol channel), `RUST_LOG` for the
  level, and an env var (`UBEL_LSP_LOG`, `MDIX_LSP_LOG` there) to also write a
  file.
- A `features/` folder, one file per feature, and a `capabilities.rs`.
- An integration test that spawns the real binary and speaks JSON-RPC.

**What differs, and why:**
- `Document` holds only text and version. The `mdix-lsp` one caches tokens,
  AST and semantic result, but the Ubel AST borrows an `AstArena`, so it
  cannot simply sit beside the source. That gets designed with the first
  feature that needs the tree (hover, go to definition).
- Capabilities advertise only what is built. `mdix-lsp` advertises a long
  list; a client calls anything advertised, so here each capability is added
  in the same change as its handler.
- Diagnostics come from `ubel_stratum_rd::check_project` (`check_source` for a
  document that is not a file), shared with the command line, instead of a
  pipeline private to the server.
- No `extensions` module (`mdix-lsp` has one for dialects built on `.mdix`).
  There is no Ubel dialect story.

## Modules

### `lib.rs`, `main.rs`

`run()` serves the protocol over stdin and stdout. `setup_logging()` wires
tracing. `main` is `#[tokio::main]` plus those two calls.

### `server.rs`

`Backend`. `initialize` returns the capabilities and server info and records the
editor's workspace folders (or `rootUri`). `did_open`, `did_change` and
`did_close` maintain the document map and call `refresh`, which checks every
open document's program on a blocking thread and publishes what changed.

**What gets published.** The server keeps what it last sent for every file.

- An open file is told about its diagnostics, or an empty list, whenever they or
  its version change. Opening a file is always answered.
- A file that is not open is told only while something is wrong in it, and is
  cleared when that stops being true.
- A file that drops out of every checked program, because the last document
  using it was closed or an import was removed, is cleared.

**Decisions:**
- Every change checks all open programs again. Programs are small, and a cache
  would need to know which edit can change which program's membership: an
  import added to any file can.
- A revision counter replaces the per-document version check, since one edit
  can change what is true of other files.

**Tests:** `tests/lsp_stdio.rs`. The revision check itself has no test: removing
it changes nothing unless two checks finish out of order, which the tests cannot
arrange.

### `project.rs`

Which program each open document belongs to. A module's name, and the directory
its imports start from, depend on the entry file of the program, and an editor
names only the file being edited.

The rule, in order:

1. A `main.ubl` in the file's directory or above it, up to the workspace folder,
   whose program summons the file (directly or not). The outermost one wins, so
   an `app/main.ubl` that is a module of the program is not taken for a program.
2. Otherwise, a file that declares `main` is its own entry, with its own
   directory as the root, exactly as `ubel check` on it.
3. Otherwise the file is a module nothing summons yet. It is checked as an entry
   whose root is the nearest directory above with a `main.ubl`, so its imports
   resolve and its `package` line matches. With no such directory, its own
   directory is the root.

Outside every workspace folder only the file's own directory is searched, so a
stray `main.ubl` higher up the disk is never picked up.

Open buffers take the place of the files on disk. A diagnostic is converted
against the text of the file it is in, with the span's offset counted from that
file's start. When two programs share a file, a diagnostic at a place and code
already reported is not repeated.

**Decisions:**
- No configuration and no project file: the rule reads only the files. A list of
  entry files in the client's `initializationOptions` is the way to extend it if
  a program has an entry with another name that the rule cannot find.
- Membership uses `outline_project`, which loads and parses a program without
  checking it.

**Tests:** unit tests in `project.rs` over open buffers, one for each step of the
rule and each bound on it.

### `analyzer.rs`

`analyze(&str) -> Vec<Diagnostic>` over `check_source`, for a document that is
not a file, and `guard`, which every run of the compiler goes through: a panic
is logged and gives an empty result.

### `converters.rs`

Compiler diagnostics to LSP diagnostics. Compiler spans carry byte offsets
plus a 1-based line and column; LSP positions are 0-based and count UTF-16
code units. `position_at` walks the text, so a line containing non-ASCII
characters gets the right column. `range_for` falls back to the span's own
line and column when its offsets do not fit the text. The diagnostic code
(`TYPE-101`) becomes the LSP `code`, source is `ubel`, a suggestion becomes a
`help:` line after the message, and secondary spans become related
information. `to_diagnostic_at` asks its caller where each span is (URI, text
and local span), so a secondary span can be in another file. No diagnostic the
compiler produces today has one there; a unit test covers the path.

### `capabilities.rs`

Full-document text sync, nothing else.

### `document.rs`, `features/mod.rs`

The document record, and a doc-only placeholder listing the first features
worth building (hover from resolved types, go to definition from the `DefId`
name resolution already records per identifier, semantic tokens from the
lexer's token kinds).

**Tests:** unit tests in `analyzer.rs`, `converters.rs`, `capabilities.rs`,
`project.rs`, and `tests/lsp_stdio.rs`, which spawns the binary, drives it with
`Content-Length` framed JSON-RPC using only `std` and `serde_json`, and
asserts the diagnostics an editor would see (code, source, position, version,
and that a fix or a close clears them), including over a project written to a
temporary directory.

## CI and Workflows

`crates/lsp` is a workspace member but not a default member. A bare
`cargo build` or `cargo test` skips it, because it pulls in `tokio` and
`tower-lsp`; `cargo test --workspace`, which `ci-check.yml` runs, includes it.
Build it directly with `cargo build -p ubel_stratum_lsp`.

`mdix-lsp` has its own `lsp-ci.yml` that builds release binaries and runs a
latency-measuring integration harness. Nothing equivalent exists here yet.

`mdix-lsp` declares `rust-version = "1.85"`, which comes from `dixscript`
itself. This crate declares none.

## Fixes and Problems

### `tests/lsp_stdio.rs`

- The first version of the test spent 30 seconds per case waiting for the
  server process to exit after `exit`. `tower-lsp` 0.20 does not end its
  serve loop when the `exit` notification arrives; it ends when the next
  message arrives or stdin closes. A real client closes the pipe, so the test
  now closes stdin after `exit` and asserts a clean exit status. The run went
  from 120 s to 0.03 s. `mdix-lsp` behaves the same way and its harness never
  waits for exit.

### Verification environment

- Built and tested in a sandbox limited to rustc 1.75. Four transitive
  dependencies resolved to releases requiring a newer compiler or the unstable
  `edition2024` feature and were pinned down there: `time` 0.3.36 (through
  `tracing-appender`), `url` 2.5.0 (avoids the ICU crates), `tracing-appender`
  0.2.3 (later releases need `thiserror` 2), and `assert_cmd` 2.0.16. The pins
  live only in that sandbox's lockfile; CI uses stable and needs none of them.
  The committed `Cargo.lock` is a newer lockfile format than rustc 1.75 can
  read, which is why the sandbox regenerates its own.

### Known limitations

- Full-document sync only; every edit re-checks every open program in full.
- A file changed on disk by another program is picked up at the next edit in the
  editor, not at once: the server does not watch files.
- Workspace folders are read at startup. A folder added later is not seen.
- A module of a program whose entry is not named `main.ubl` is checked without
  that program. Its own imports resolve when the entry is in the same directory.
- `@cfg(build.test)` items are left out, as `ubel check` leaves them out, so the
  editor reports only syntax errors inside them.
- As with `ubel check`, a program stops at the first stage with errors, so a
  syntax error in one file hides the type errors of the others until fixed.
- The unterminated-interpolation error (`LEX-006`) carries byte offsets at the
  end of the file beside the line of the literal, and the offsets are what the
  converter uses, so the editor underlines the end of the file.
- Spans from a string-interpolation hole can be relative to the hole. The
  converter falls back to line and column for those, which is right to within
  a character but not a full range.
- Diagnostics are all reported as errors; the compiler has no warning level
  yet.
