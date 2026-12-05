//! The target a module is emitted for (docs/FFI_DESIGN.md, decisions D16 and D17).
//!
//! The language leaves two widths to the platform: a pointer, and so `usize` and `isize`, and a C `long`. The emitter
//! used to be target-neutral (one `.ll` for 32 and 64 bits); a program that uses `usize` is now emitted for the width
//! of the machine it will run on, which the driver asks clang for with the same target flags it links with.

use std::path::Path;
use std::process::{Command, Stdio};

/// The widths of the target, in bits. Only 32 and 64 are supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// A pointer, and so `usize` and `isize`.
    pub ptr_bits: u32,
    /// A C `long`: 32 on 32-bit targets and on 64-bit Windows, 64 on the other 64-bit ones.
    pub long_bits: u32,
}

impl Default for Target {
    /// 64-bit pointers and 64-bit `long`: what every host the project is developed on has.
    fn default() -> Target {
        Target { ptr_bits: 64, long_bits: 64 }
    }
}

impl Target {
    /// Read the widths out of `clang -dM -E` output (the predefined macros). `None` if either is missing or is not 32
    /// or 64 bits, so an unsupported target is never taken for a supported one.
    pub fn from_predefined_macros(text: &str) -> Option<Target> {
        let size = |name: &str| -> Option<u32> {
            text.lines().find_map(|l| {
                let (n, v) = l.strip_prefix("#define ")?.split_once(' ')?;
                if n == name { v.trim().parse::<u32>().ok() } else { None }
            })
        };
        let ptr_bits = size("__SIZEOF_POINTER__")? * 8;
        let long_bits = size("__SIZEOF_LONG__")? * 8;
        let ok = |b: u32| b == 32 || b == 64;
        if ok(ptr_bits) && ok(long_bits) {
            Some(Target { ptr_bits, long_bits })
        } else {
            None
        }
    }
}

/// The part of the user's `--` arguments that can change the target: `-m32`, `-march=...`, `--target=...`,
/// `-target X`, `-arch X` and the like. The rest (files, libraries, `-D`, sanitizers) is left out, so asking clang
/// for its predefined macros never reads a file or fails on an archive.
pub fn target_flags(extra: &[String]) -> Vec<String> {
    let mut flags = Vec::new();
    let mut i = 0;
    while i < extra.len() {
        let a = extra[i].as_str();
        if a == "-mllvm" {
            i += 2;
            continue;
        }
        if a == "-target" || a == "-arch" {
            flags.push(a.to_string());
            if let Some(v) = extra.get(i + 1) {
                flags.push(v.clone());
            }
            i += 2;
            continue;
        }
        if a.starts_with("-m") || a.starts_with("--target=") {
            flags.push(a.to_string());
        }
        i += 1;
    }
    flags
}

/// Ask `compiler` for the target the `extra` flags select. `None` if it cannot say.
pub fn query(compiler: &Path, extra: &[String]) -> Option<Target> {
    let out = Command::new(compiler)
        .args(target_flags(extra))
        .args(["-dM", "-E", "-x", "c", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Target::from_predefined_macros(&String::from_utf8_lossy(&out.stdout))
}
