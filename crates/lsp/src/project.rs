// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_lsp.md, section "project.rs"
// ============================================================================
// crates/lsp/src/project.rs
//! Which program each open document belongs to, and what checking those
//! programs reports.
//!
//! A module's name, and where its imports are looked for, depend on the file
//! the program starts at. An editor names only the file being edited, so that
//! file's program is found here: a `main.ubl` above it that summons it, or
//! else the file on its own.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use tower_lsp::lsp_types::{Diagnostic as LspDiagnostic, Url};
use ubel_stratum::lexer::Span;
use ubel_stratum_rd::modules::{
    check_project, outline_project, DiskSources, ProgramOutline, SourceProvider,
};

use crate::analyzer;
use crate::converters::{to_diagnostic_at, to_diagnostics, Place};
use crate::document::Document;

/// The file a directory's program starts at.
const ENTRY_FILE: &str = "main.ubl";

/// Diagnostics by file.
pub type Report = BTreeMap<Url, Vec<LspDiagnostic>>;

/// The open documents that are files, by path.
type Open<'a> = HashMap<PathBuf, &'a Document>;

/// A program: the directory its module paths start from, and its entry file,
/// relative to that directory with `/` between the parts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Program {
    root:  PathBuf,
    entry: String,
}

/// The text of a program's files: the editor's buffer for a file that is open,
/// the disk for every other.
struct Buffers<'a> {
    root: &'a Path,
    open: &'a Open<'a>,
}

impl SourceProvider for Buffers<'_> {
    fn read(&self, path: &str) -> Option<String> {
        match self.open.get(&self.root.join(path)) {
            Some(document) => Some(document.source.clone()),
            None => DiskSources { root: self.root.to_path_buf() }.read(path),
        }
    }
}

/// Check every program that an open document belongs to. `folders` are the
/// directories the editor has open, which bound the search for a `main.ubl`.
pub fn analyze_workspace(documents: &[Document], folders: &[PathBuf]) -> Report {
    let mut report = Report::new();
    let mut open = Open::new();
    let mut alone = Vec::new();
    for document in documents {
        match document.uri.to_file_path() {
            Ok(path) => {
                open.insert(path, document);
            }
            // Not a file (`untitled:`), so there is nothing to summon from.
            Err(()) => alone.push(document),
        }
    }

    let mut finder = Finder { open: &open, folders, outlines: HashMap::new() };
    let mut programs = BTreeSet::new();
    for (path, document) in &open {
        match analyzer::guard(|| finder.program_of(path)) {
            Some(program) => {
                programs.insert(program);
            }
            None => alone.push(*document),
        }
    }

    for program in &programs {
        let found = analyzer::guard(|| check(program, &open));
        merge(&mut report, found);
    }
    for document in alone {
        let diagnostics = analyzer::analyze(&document.source);
        report.insert(
            document.uri.clone(),
            to_diagnostics(&diagnostics, &document.source, &document.uri),
        );
    }
    report
}

struct Finder<'a> {
    open:     &'a Open<'a>,
    folders:  &'a [PathBuf],
    outlines: HashMap<Program, ProgramOutline>,
}

impl Finder<'_> {
    /// The program to check for the file at `path`; `None` when the path has
    /// no name the compiler can use.
    fn program_of(&mut self, path: &Path) -> Option<Program> {
        let directory = path.parent()?;
        let roots = self.roots_above(directory);

        // A `main.ubl` that summons the file, directly or not. The outermost
        // one wins, so a `main.ubl` lower down that is itself a module of the
        // program is not taken for a program of its own.
        for root in &roots {
            let program = Program { root: root.clone(), entry: ENTRY_FILE.to_string() };
            let relative = relative_to(path, root)?;
            if self.outline(&program).files.contains(&relative) {
                return Some(program);
            }
        }

        // Nothing summons it. A file with its own `main` is a program, checked
        // as `ubel check` would. A module without one most likely belongs to
        // the nearest program above, and its imports are written from there.
        let own = Program { root: directory.to_path_buf(), entry: relative_to(path, directory)? };
        if self.outline(&own).entry_has_main {
            return Some(own);
        }
        match roots.last() {
            Some(root) => Some(Program { root: root.clone(), entry: relative_to(path, root)? }),
            None => Some(own),
        }
    }

    /// The directories from `directory` up to the editor's folder that hold a
    /// `main.ubl`, outermost first. Outside every folder only `directory`
    /// itself is looked at, so that a stray `main.ubl` higher up the disk is
    /// never picked up.
    fn roots_above(&self, directory: &Path) -> Vec<PathBuf> {
        let top = self
            .folders
            .iter()
            .filter(|folder| directory.starts_with(folder))
            .min_by_key(|folder| folder.components().count());
        let mut roots: Vec<PathBuf> = match top {
            Some(top) => directory
                .ancestors()
                .take_while(|a| a.starts_with(top))
                .map(Path::to_path_buf)
                .collect(),
            None => vec![directory.to_path_buf()],
        };
        roots.reverse();
        roots.retain(|root| Buffers { root: root.as_path(), open: self.open }.read(ENTRY_FILE).is_some());
        roots
    }

    fn outline(&mut self, program: &Program) -> &ProgramOutline {
        let open = self.open;
        self.outlines.entry(program.clone()).or_insert_with(|| {
            outline_project(&program.entry, &Buffers { root: program.root.as_path(), open })
        })
    }
}

/// `path` below `root`, with `/` between the parts.
fn relative_to(path: &Path, root: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.strip_prefix(root).ok()?.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Check one program, and place each diagnostic in the file it is about.
fn check(program: &Program, open: &Open<'_>) -> Vec<(Url, LspDiagnostic)> {
    let sources = Buffers { root: program.root.as_path(), open };
    let checked = check_project(&program.entry, &sources);
    // One URI per file: the editor's own spelling for a file it has open.
    let uris: Vec<Option<Url>> = checked
        .map
        .files()
        .iter()
        .map(|file| {
            let path = program.root.join(&file.path);
            match open.get(&path) {
                Some(document) => Some(document.uri.clone()),
                None => Url::from_file_path(&path).ok(),
            }
        })
        .collect();

    // The file a span is in and the span counted from that file's start. A
    // span in no file (the prelude) is reported at the top of the entry file.
    let index_of = |span: Span| {
        checked
            .map
            .file_of(span)
            .and_then(|file| checked.map.files().iter().position(|f| f.base == file.base))
    };
    let mut out = Vec::new();
    for diagnostic in &checked.diagnostics {
        let Some(at) = index_of(diagnostic.primary_span) else {
            if let Some(Some(uri)) = uris.first() {
                let source = checked.map.files()[0].source.as_str();
                let top = |_: Span| Place { uri: uri.clone(), source, span: Span::new(0, 0, 1, 1) };
                out.push((uri.clone(), to_diagnostic_at(diagnostic, &top)));
            }
            continue;
        };
        let Some(uri) = uris[at].clone() else { continue };
        let locate = |span: Span| {
            // A related span that has no file of its own stays with the primary one.
            let index = index_of(span).filter(|&i| uris[i].is_some()).unwrap_or(at);
            let file = &checked.map.files()[index];
            let mut local = span;
            local.start = span.start.saturating_sub(file.base);
            local.end = span.end.saturating_sub(file.base);
            Place {
                uri:    uris[index].clone().unwrap_or_else(|| uri.clone()),
                source: file.source.as_str(),
                span:   local,
            }
        };
        out.push((uri.clone(), to_diagnostic_at(diagnostic, &locate)));
    }
    out
}

/// Add one program's diagnostics to the report. A file that two programs
/// share is not told the same thing twice; what one program says twice is
/// kept.
fn merge(report: &mut Report, found: Vec<(Url, LspDiagnostic)>) {
    let before: HashMap<Url, usize> = report.iter().map(|(uri, list)| (uri.clone(), list.len())).collect();
    for (uri, diagnostic) in found {
        let earlier = before.get(&uri).copied().unwrap_or(0);
        let list = report.entry(uri).or_default();
        let repeated = list[..earlier]
            .iter()
            .any(|d| d.range == diagnostic.range && d.code == diagnostic.code);
        if !repeated {
            list.push(diagnostic);
        }
    }
}

#[cfg(test)]
mod tests {
    //! The files here exist only as open buffers, under a directory that is
    //! not on any disk, so nothing is read from the machine running them.
    //! `tests/lsp_stdio.rs` covers files on disk.

    use super::*;

    const TOP: &str = "/ubel-lsp-test/project";

    fn uri(path: &str) -> Url {
        Url::parse(&format!("file://{TOP}/{path}")).unwrap()
    }

    fn documents(files: &[(&str, &str)]) -> Vec<Document> {
        files.iter().map(|(path, text)| Document::new(uri(path), text.to_string(), 1)).collect()
    }

    fn analyze_in(files: &[(&str, &str)], folders: &[&str]) -> Report {
        let folders: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
        analyze_workspace(&documents(files), &folders)
    }

    /// Every diagnostic as `path CODE line`, lines counted from 1.
    fn found(report: &Report) -> Vec<String> {
        let prefix = format!("file://{TOP}/");
        report
            .iter()
            .flat_map(|(uri, list)| {
                let path = uri.as_str().trim_start_matches(prefix.as_str()).to_string();
                list.iter().map(move |d| {
                    let code = match &d.code {
                        Some(tower_lsp::lsp_types::NumberOrString::String(code)) => code.clone(),
                        _ => String::new(),
                    };
                    format!("{path} {code} {}", d.range.start.line + 1)
                })
            })
            .collect()
    }

    const MAIN: (&str, &str) = (
        "main.ubl",
        "summon game.physics\nfn main() void { let n: int = physics.step() }\n",
    );
    const PHYSICS: (&str, &str) = (
        "game/physics.ubl",
        "package game.physics\nsummon game.vec\npub fn step() int { return vec.length() }\n",
    );
    const VEC: (&str, &str) =
        ("game/vec.ubl", "package game.vec\npub fn length() int { return 1 }\n");

    #[test]
    fn a_program_of_several_open_files_is_clean() {
        assert_eq!(found(&analyze_in(&[MAIN, PHYSICS, VEC], &[TOP])), Vec::<String>::new());
    }

    #[test]
    fn an_error_is_placed_in_the_file_and_line_it_is_in() {
        let vec = ("game/vec.ubl", "package game.vec\npub fn length() int {\n    return \"one\"\n}\n");
        let report = analyze_in(&[MAIN, PHYSICS, vec], &[TOP]);
        assert_eq!(found(&report), vec!["game/vec.ubl TYPE-101 3"]);

        // The whole range, not only the line: offsets are counted from the
        // start of the file, as for a file checked alone.
        let alone = to_diagnostics(&analyzer::analyze(vec.1), vec.1, &uri(vec.0));
        assert_ne!(alone[0].range.start, alone[0].range.end);
        assert_eq!(report[&uri(vec.0)][0].range, alone[0].range);
    }

    #[test]
    fn a_module_is_checked_inside_the_program_that_summons_it() {
        // Only the module is open. `main.ubl` uses it wrongly, which shows that
        // the program was checked and not the module alone.
        let main = ("main.ubl", "summon game.physics\nfn main() void { let s: string = physics.step() }\n");
        let finder_files = [main, PHYSICS, VEC];
        let report = analyze_in(&finder_files, &[TOP]);
        assert_eq!(found(&report), vec!["main.ubl TYPE-101 2"]);
    }

    #[test]
    fn a_module_that_nothing_summons_is_resolved_from_the_program_above_it() {
        // `main.ubl` does not summon anything, and the new module's own path to
        // `game.vec` only works from the directory of `main.ubl`. Its one type
        // error shows that it is checked, and that the import resolved.
        let main = ("main.ubl", "fn main() void { }\n");
        let fresh = (
            "game/fresh.ubl",
            "package game.fresh\nsummon game.vec\npub fn f() string { return vec.length() }\n",
        );
        assert_eq!(
            found(&analyze_in(&[main, fresh, VEC], &[TOP])),
            vec!["game/fresh.ubl TYPE-101 3"]
        );
    }

    #[test]
    fn a_file_with_its_own_main_is_a_program_of_its_own() {
        // Beside a project that does not summon it, its imports start from its
        // own directory. The type error shows that its program was checked.
        let main = ("main.ubl", "fn main() void { }\n");
        let tool = ("tools/gen.ubl", "summon helper\nfn main() void { let s: string = helper.f() }\n");
        let helper = ("tools/helper.ubl", "pub fn f() int { return 1 }\n");
        assert_eq!(
            found(&analyze_in(&[main, tool, helper], &[TOP])),
            vec!["tools/gen.ubl TYPE-101 2"]
        );
    }

    #[test]
    fn without_a_folder_only_the_files_own_directory_has_the_entry() {
        // A clean project with no folder open: the `main.ubl` one level above
        // the module is not looked for, so the module is checked from its own
        // directory, where its import does not resolve.
        let report = analyze_in(&[MAIN, PHYSICS, VEC], &[]);
        let got = found(&report);
        assert!(got.iter().any(|d| d.starts_with("game/physics.ubl NAME-")), "{got:?}");
    }

    #[test]
    fn a_folder_bounds_the_search_for_the_entry() {
        let inner = format!("{TOP}/game");
        let got = found(&analyze_in(&[MAIN, PHYSICS, VEC], &[inner.as_str()]));
        assert!(got.iter().any(|d| d.starts_with("game/physics.ubl NAME-")), "{got:?}");
    }

    #[test]
    fn the_outermost_program_that_summons_a_file_wins() {
        // `app/main.ubl` is a module of the outer program, and its import only
        // resolves from there.
        let outer = ("main.ubl", "summon app.main as app\nfn main() void { app.start() }\n");
        let inner = ("app/main.ubl", "package app.main\nsummon game.vec\npub fn start() { let n = vec.length() }\n");
        assert_eq!(found(&analyze_in(&[outer, inner, VEC], &[TOP])), Vec::<String>::new());
    }

    #[test]
    fn a_nested_program_the_outer_one_does_not_summon_is_checked_from_itself() {
        let outer = ("main.ubl", "fn main() void { }\n");
        let demo = ("demo/main.ubl", "summon parts\nfn main() void { let s: string = parts.f() }\n");
        let parts = ("demo/parts.ubl", "pub fn f() int { return 1 }\n");
        assert_eq!(
            found(&analyze_in(&[outer, demo, parts], &[TOP])),
            vec!["demo/main.ubl TYPE-101 2"]
        );
    }

    #[test]
    fn a_file_shared_by_two_programs_is_not_told_twice() {
        let shared = ("shared.ubl", "pub fn f() int { return \"x\" }\n");
        let main = ("main.ubl", "summon shared\nfn main() void { shared.f() }\n");
        let tool = ("tool.ubl", "summon shared\nfn main() void { shared.f() }\n");
        assert_eq!(
            found(&analyze_in(&[main, tool, shared], &[TOP])),
            vec!["shared.ubl TYPE-101 1"]
        );
    }

    #[test]
    fn an_open_file_is_reported_under_the_editors_own_uri() {
        // Editors differ in what they percent-encode. `%61` is an `a`.
        let spelled = uri("m%61in.ubl");
        let text = "fn main() void { let x: int = \"a\" }\n";
        let document = Document::new(spelled.clone(), text.into(), 1);
        let report = analyze_workspace(&[document], &[]);
        assert_eq!(report.keys().collect::<Vec<_>>(), vec![&spelled]);
        assert_eq!(report[&spelled].len(), 1);
    }

    #[test]
    fn a_document_that_is_not_a_file_is_checked_on_its_own() {
        let untitled = Url::parse("untitled:Untitled-1").unwrap();
        let document = Document::new(untitled.clone(), "fn main() void { let x: int = \"a\" }\n".into(), 1);
        let report = analyze_workspace(&[document], &[]);
        assert_eq!(report[&untitled].len(), 1);
    }
}
