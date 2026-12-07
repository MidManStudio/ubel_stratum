#!/usr/bin/env bash
# crates/ubel_llvm/scripts/run_engine_demo.sh
#
# FFI step 6 (docs/FFI_DESIGN.md, D24 stage 3): a Ubel Stratum program linked against the REAL mid-ecs static library
# of the engine (Mid-D-Man/mid-engine). It is what .github/workflows/ubel-engine-demo.yml runs, and it runs by hand:
#
#   cargo build --release -p ubel_stratum_cli
#   git clone https://github.com/Mid-D-Man/mid-engine
#   bash crates/ubel_llvm/scripts/run_engine_demo.sh --engine mid-engine [--ubel path/to/ubel] [--demo path/to/file.ubl]
#
# In order:
#   1. builds the engine's C library with   cargo rustc -p mid-ecs --release --lib --crate-type staticlib
#      -- --print native-static-libs   (one build: libmid_ecs.a, and the system libraries Rust needs on this machine);
#   2. checks that every library rustc names (m and c are always linked) is declared by an @link line in the demo, and
#      names the ones that are not, before the linker has the chance to say "undefined reference";
#   3. ubel build <demo> -- -L<the directory of libmid_ecs.a>;
#   4. runs the program and compares its output with the `// out:` lines of the demo.
#
# Environment (all optional):
#   ENGINE_DIR   the engine checkout (instead of --engine)
#   CLANG        the compiler to use (passed as --cc); default: let `ubel build` search
#   OUT_DIR      where the engine build, the program and the logs go (default: ${TMPDIR:-/tmp}/ubel_engine_demo);
#                the engine build is kept there, so a second run only builds the demo
#   OPT          the -O level for ubel build (default 2)
#   CARGO        the cargo command (default cargo)
#
# Exit status 0 when the program printed what the demo says, 1 when anything else went wrong with the engine, the
# link or the output, 2 when the script was not started properly (no engine, no ubel, not Linux). A markdown summary
# goes to stdout and to $OUT_DIR/summary.md. Linux only so far: the @link list of the demo is the Linux one.
# Portable bash (3.2 and newer), no bash 4 features.

set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"

engine="${ENGINE_DIR:-}"
ubel=""
demo="$root/crates/ubel_llvm/engine/world_lifecycle.ubl"
while [ $# -gt 0 ]; do
  case "$1" in
    --engine|--ubel|--demo)
      if [ $# -lt 2 ]; then echo "$1 needs a value" >&2; exit 2; fi
      case "$1" in
        --engine) engine="$2" ;;
        --ubel) ubel="$2" ;;
        --demo) demo="$2" ;;
      esac
      shift 2 ;;
    -h|--help) sed -n '2,31p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1 (try --help)" >&2; exit 2 ;;
  esac
done
[ -n "$ubel" ] || ubel="${CARGO_TARGET_DIR:-$root/target}/release/ubel"

if [ "$(uname -s)" != "Linux" ]; then
  echo "run_engine_demo.sh: Linux only so far (the demo's @link list is the Linux one); this is $(uname -s)" >&2
  exit 2
fi
if [ -z "$engine" ] || [ ! -f "$engine/crates/mid-ecs/Cargo.toml" ]; then
  echo "run_engine_demo.sh: no engine checkout: give --engine DIR (or ENGINE_DIR) where DIR/crates/mid-ecs/Cargo.toml exists" >&2
  exit 2
fi
if [ ! -x "$ubel" ]; then
  echo "run_engine_demo.sh: ubel binary not found: $ubel (build it with: cargo build --release -p ubel_stratum_cli)" >&2
  exit 2
fi
if [ ! -f "$demo" ]; then
  echo "run_engine_demo.sh: demo not found: $demo" >&2
  exit 2
fi

engine="$(cd "$engine" && pwd)"
cargo="${CARGO:-cargo}"
opt="${OPT:-2}"
out="${OUT_DIR:-${TMPDIR:-/tmp}/ubel_engine_demo}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
rm -f "$out/summary.md" "$out/engine-build.log" "$out/ubel-build.log" "$out/actual.txt" "$out/expected.txt" \
  "$out/stderr.txt" "$out/world_lifecycle"

engine_rev="$(git -C "$engine" rev-parse --short HEAD 2>/dev/null || echo unknown)"
failed=0
notes=""

say() { printf '%s\n' "$*"; }
note() { notes="$notes- $*"$'\n'; }
finish() {
  {
    say "## Engine demo: Ubel Stratum against the real mid-ecs"
    say ""
    say "- engine: \`$engine_rev\` ($engine)"
    say "- machine: \`$(uname -m)\`, rustc: \`$(rustc --version 2>/dev/null || echo unknown)\`"
    say "- ubel: \`$("$ubel" --version 2>/dev/null | head -n 1)\`, demo: \`$demo\`"
    say ""
    if [ -n "$notes" ]; then printf '%s' "$notes"; say ""; fi
    if [ "$failed" -eq 0 ]; then say "**Passed**: the program printed exactly the \`// out:\` lines of the demo."
    else say "**Failed** (see above and the logs in \`$out\`)."; fi
  } | tee "$out/summary.md"
  exit "$failed"
}

# 1. The engine's static library, and the system libraries it needs.
say "== 1. building the engine's mid-ecs static library (engine $engine_rev)"
# No colour: a runner sets CARGO_TERM_COLOR=always, and the escape codes land inside the note that is parsed below (the
# first run on a runner saw "-lc" followed by an escape code and reported the library "c" as not declared).
( cd "$engine" && CARGO_TERM_COLOR=never "$cargo" rustc -p mid-ecs --release --lib --crate-type staticlib \
    --target-dir "$out/engine-target" -- --print native-static-libs ) > "$out/engine-build.log" 2>&1
status=$?
if [ "$status" -ne 0 ]; then
  say "the engine build failed (exit $status); the end of the log:"
  tail -n 25 "$out/engine-build.log"
  note "the engine did not build: $out/engine-build.log"
  failed=1; finish
fi
lib_dir="$out/engine-target/release"
if [ ! -f "$lib_dir/libmid_ecs.a" ]; then
  say "the engine build finished but $lib_dir/libmid_ecs.a is not there"
  note "no libmid_ecs.a after the engine build"
  failed=1; finish
fi
note "libmid_ecs.a: $(wc -c < "$lib_dir/libmid_ecs.a" | tr -d ' ') bytes"

# 2. Does the demo declare every library rustc named?
# Strip terminal escape sequences as well, whatever turned them on (the sed here has to run on BSD and GNU).
esc="$(printf '\033')"
native_line="$(grep 'native-static-libs:' "$out/engine-build.log" | tail -n 1 | sed "s/${esc}\[[0-9;]*[A-Za-z]//g" \
  | sed 's/.*native-static-libs: *//')"
if [ -z "$native_line" ]; then
  say "rustc printed no native-static-libs line; the end of the log:"
  tail -n 15 "$out/engine-build.log"
  note "rustc gave no list of system libraries"
  failed=1; finish
fi
say "== 2. system libraries rustc names: $native_line"
note "rustc names: $native_line"
needed=""
other=""
for tok in $native_line; do
  case "$tok" in
    -lm|-lc) ;;
    -l*) needed="$needed ${tok#-l}" ;;
    *) other="$other $tok" ;;
  esac
done
declared="$(sed -n 's/^@link("\([A-Za-z0-9_.+-]*\)")[[:space:]]*$/\1/p' "$demo" | tr '\n' ' ')"
missing=""
for lib in $needed; do
  case " $declared " in *" $lib "*) ;; *) missing="$missing $lib" ;; esac
done
extra=""
for lib in $declared; do
  [ "$lib" = "mid_ecs" ] && continue
  case " $needed " in *" $lib "*) ;; *) extra="$extra $lib" ;; esac
done
if [ -n "$other" ]; then
  say "rustc also names things that are not -l libraries:$other (the Linux demo cannot declare them)"
  note "not a -l library:$other"
  failed=1
fi
if [ -n "$missing" ]; then
  for lib in $missing; do
    say "the demo does not declare the library \"$lib\" that rustc says the engine needs: add @link(\"$lib\") to an extern fn in $demo"
  done
  note "the demo misses @link for:$missing"
  failed=1
fi
if [ -n "$extra" ]; then
  say "the demo declares libraries that rustc does not name (harmless):$extra"
  note "declared but not named by rustc:$extra"
fi
[ "$failed" -eq 0 ] || finish

# 3. Build the demo against it.
say "== 3. ubel build $(basename "$demo")"
args=()
[ -n "${CLANG:-}" ] && args=(--cc "$CLANG")
"$ubel" build "$demo" -o "$out/world_lifecycle" -O "$opt" ${args[@]+"${args[@]}"} -- "-L$lib_dir" > "$out/ubel-build.log" 2>&1
status=$?
cat "$out/ubel-build.log"
if [ "$status" -ne 0 ] || [ ! -x "$out/world_lifecycle" ]; then
  note "ubel build failed (exit $status): $out/ubel-build.log"
  failed=1; finish
fi

# 4. Run it and compare.
say "== 4. running the program"
"$out/world_lifecycle" > "$out/actual.txt" 2> "$out/stderr.txt"
status=$?
grep '^// out: ' "$demo" | sed 's#^// out: ##' > "$out/expected.txt"
if [ "$status" -ne 0 ]; then
  say "the program exited with status $status; its stderr:"
  cat "$out/stderr.txt"
  note "the program exited with status $status"
  failed=1
fi
if diff -u "$out/expected.txt" "$out/actual.txt" > "$out/diff.txt"; then
  say "output equals the $(wc -l < "$out/expected.txt" | tr -d ' ') expected lines:"
  sed 's/^/    /' "$out/actual.txt"
else
  say "output differs from the // out: lines (- expected, + actual):"
  cat "$out/diff.txt"
  note "the output differs from the expected lines"
  failed=1
fi
finish
