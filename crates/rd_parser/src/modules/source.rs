//! Where module text comes from, and which file a span belongs to.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ubel_stratum::lexer::{Span, Token, TokenType};
use ubel_stratum::lexer::token::InterpolationPart;

/// Reads the files of a program. Paths are relative to the directory of the
/// entry file and use `/`, for example `game/physics.ubl`.
pub trait SourceProvider {
    /// The text of the file, or `None` when there is no file with exactly
    /// that name (case included).
    fn read(&self, path: &str) -> Option<String>;
}

/// Files under a directory on disk.
pub struct DiskSources {
    pub root: PathBuf,
}

impl SourceProvider for DiskSources {
    fn read(&self, path: &str) -> Option<String> {
        // Each part is matched against the directory listing: a file system
        // that ignores case (the macOS default) would otherwise let
        // `summon Physics` load `physics.ubl` here and fail elsewhere.
        let mut at = if self.root.as_os_str().is_empty() { PathBuf::from(".") } else { self.root.clone() };
        for part in path.split('/') {
            let found = std::fs::read_dir(&at).ok()?.flatten().any(|e| e.file_name() == part);
            if !found {
                return None;
            }
            at.push(part);
        }
        std::fs::read_to_string(at).ok()
    }
}

/// Files held in memory, for tests and tools.
#[derive(Default)]
pub struct MemorySources {
    pub files: BTreeMap<String, String>,
}

impl MemorySources {
    pub fn new(files: &[(&str, &str)]) -> Self {
        MemorySources { files: files.iter().map(|(p, s)| (p.to_string(), s.to_string())).collect() }
    }
}

impl SourceProvider for MemorySources {
    fn read(&self, path: &str) -> Option<String> {
        self.files.get(path).cloned()
    }
}

/// One file of a program.
pub struct SourceFile {
    /// Dotted module name, `game.physics`.
    pub module: String,
    /// Path relative to the root, `game/physics.ubl`.
    pub path: String,
    pub source: String,
    /// Added to the byte offsets of this file's spans, so that a span is
    /// unique across the program. The entry file's base is 0.
    pub base: usize,
}

/// Every file of a program, in the order it was read.
#[derive(Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }

    /// Adds a file and returns its index. Lines and columns stay per file.
    pub(crate) fn add(&mut self, module: String, path: String, source: String) -> usize {
        let base = self.files.last().map_or(0, |f| f.base + f.source.len() + 1);
        self.files.push(SourceFile { module, path, source, base });
        self.files.len() - 1
    }

    /// The file a span is in; `None` for the prelude.
    pub fn file_of(&self, span: Span) -> Option<&SourceFile> {
        if span.is_prelude() {
            return None;
        }
        self.files.iter().rev().find(|f| f.base <= span.start)
    }
}

/// Moves every span of a file's tokens to its place in the program, the
/// tokens inside `$"{..}"` holes included.
pub(crate) fn shift(tokens: &mut [Token], base: usize) {
    if base == 0 {
        return;
    }
    for token in tokens {
        token.span.start += base;
        token.span.end += base;
        if let TokenType::InterpolatedString(parts) = &mut token.kind {
            for part in parts {
                if let InterpolationPart::Expr(inner) = part {
                    shift(inner, base);
                }
            }
        }
    }
}
