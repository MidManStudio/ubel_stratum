//! `summon` across files (docs/MODULE_DESIGN.md).
//!
//! The entry file and every module it summons are parsed, then linked into
//! one `Program` in which the items of a module have module qualified names
//! (`game.physics::Body`). Sema, the interpreter and the other passes see one
//! program. A program of one module is not rewritten at all.

mod link;
mod source;
mod visibility;

pub use source::{DiskSources, MemorySources, SourceFile, SourceMap, SourceProvider};

use std::collections::{HashMap, VecDeque};

use ubel_stratum::{
    ast::{
        arena::AstArena,
        cfg_filter::{filter_program_with_cfg, CfgContext},
        root::{ImportKind, Item, Program},
    },
    builtins::std_modules::STD_ROOT,
    error_management::{errors::NameError, render_located, Diagnosable, Diagnostic, ErrorManager},
    lexer::Span,
    sema::sema_context::SemaContext,
};

use crate::check::{drain, Stage};
use link::{Linker, Scopes, Unit};

/// What checking a program of one or more files produced.
pub struct ProjectReport {
    /// The first stage that reported errors, or `Clean`.
    pub stage: Stage,
    pub diagnostics: Vec<Diagnostic>,
    /// Non-fatal warnings collected across loaded modules (such as `CFG-008`).
    pub warnings: Vec<Diagnostic>,
    /// Every file that was read.
    pub map: SourceMap,
    /// Whether the program was linked from modules.
    pub linked: bool,
}

impl ProjectReport {
    pub fn is_clean(&self) -> bool {
        self.diagnostics.is_empty()
    }

    fn several_files(&self) -> bool {
        self.map.files().len() > 1
    }

    /// The file a diagnostic is in, when the program has more than one.
    pub fn file_of(&self, diag: &Diagnostic) -> Option<&str> {
        if !self.several_files() {
            return None;
        }
        self.map.file_of(diag.primary_span).map(|f| f.path.as_str())
    }

    /// Every diagnostic as text. With one file this is what `render_all`
    /// prints; with several, each location also names its file.
    pub fn render(&self) -> String {
        self.render_list(&self.diagnostics)
    }

    /// Every non-fatal warning as text.
    pub fn render_warnings(&self) -> String {
        self.render_list(&self.warnings)
    }

    fn render_list(&self, list: &[Diagnostic]) -> String {
        let entry = self.map.files().first().map_or("", |f| f.source.as_str());
        let locate = |span: Span| match self.map.file_of(span) {
            Some(file) => (self.several_files().then(|| file.path.as_str()), file.source.as_str()),
            None => (None, entry),
        };
        list.iter().map(|d| render_located(d, &locate)).collect::<Vec<_>>().join("\n")
    }
}

/// A checked program: what the interpreter or a backend needs.
pub struct Checked<'ast> {
    pub program: Program<'ast>,
    pub sema: SemaContext,
}

pub struct Project<'ast> {
    pub report: ProjectReport,
    /// Present when the report is clean.
    pub checked: Option<Checked<'ast>>,
}

/// Lex, parse, link and analyse the program that starts at `entry`, a path
/// relative to the provider's root.
pub fn check_project(entry: &str, sources: &(dyn SourceProvider + Sync)) -> ProjectReport {
    check_project_with_cfg(entry, sources, false)
}

/// Like [`check_project`], setting `@cfg(build.test)` to `build_test`.
pub fn check_project_with_cfg(
    entry: &str,
    sources: &(dyn SourceProvider + Sync),
    build_test: bool,
) -> ProjectReport {
    check_project_with_ctx(entry, sources, &CfgContext::host_default(build_test))
}

/// Like [`check_project`], evaluating `@cfg` and `@cfg_attr` with `ctx`.
pub fn check_project_with_ctx(
    entry: &str,
    sources: &(dyn SourceProvider + Sync),
    ctx: &CfgContext,
) -> ProjectReport {
    ubel_stratum::stack::with_big_stack(|| {
        let arena = AstArena::new();
        compile_project_with_ctx(&arena, entry, sources, ctx).report
    })
}

/// What loading a program says about it, without checking it.
pub struct ProgramOutline {
    /// The path of every file that is part of the program, the entry file
    /// first. Empty when there is no entry file.
    pub files: Vec<String>,
    /// Whether the entry file declares a top-level function named `main`.
    pub entry_has_main: bool,
}

/// Read the program that starts at `entry` and follow its imports, stopping
/// short of linking and sema. Tools use it to find which program a file
/// belongs to.
pub fn outline_project(entry: &str, sources: &(dyn SourceProvider + Sync)) -> ProgramOutline {
    ubel_stratum::stack::with_big_stack(|| {
        let arena = AstArena::new();
        // As `ubel check` reads it: `@cfg(build.test)` items are left out.
        let ctx = CfgContext::host_default(false);
        let mut loader = Loader::new(&arena, sources, &ctx);
        if loader.read(&module_name(entry), entry).is_none() {
            return ProgramOutline { files: Vec::new(), entry_has_main: false };
        }
        loader.load_imports();
        let entry_has_main = loader.modules[0].program.as_ref().is_some_and(|program| {
            program.items.iter().any(|item| matches!(item, Item::Function(f) if f.name == "main"))
        });
        let files = loader
            .modules
            .iter()
            .zip(loader.map.files())
            .filter(|(module, _)| module.included)
            .map(|(_, file)| file.path.clone())
            .collect();
        ProgramOutline { files, entry_has_main }
    })
}

/// The module a file is, from its path below the root: `game/physics.ubl` is
/// `game.physics`.
fn module_name(path: &str) -> String {
    path.strip_suffix(".ubl").unwrap_or(path).replace('/', ".")
}

/// [`check_project`], keeping the program and what sema learned about it.
pub fn compile_project<'ast>(
    arena: &'ast AstArena,
    entry: &str,
    sources: &dyn SourceProvider,
) -> Project<'ast> {
    compile_project_with_cfg(arena, entry, sources, false)
}

/// Like [`compile_project`], setting `@cfg(build.test)` to `build_test`.
pub fn compile_project_with_cfg<'ast>(
    arena: &'ast AstArena,
    entry: &str,
    sources: &dyn SourceProvider,
    build_test: bool,
) -> Project<'ast> {
    compile_project_with_ctx(arena, entry, sources, &CfgContext::host_default(build_test))
}

/// Like [`compile_project`], evaluating `@cfg` and `@cfg_attr` with `ctx`.
pub fn compile_project_with_ctx<'ast>(
    arena: &'ast AstArena,
    entry: &str,
    sources: &dyn SourceProvider,
    ctx: &CfgContext,
) -> Project<'ast> {
    let mut loader = Loader::new(arena, sources, ctx);
    if loader.read(&module_name(entry), entry).is_none() {
        let diagnostic = NameError::UnresolvedImport { path: entry.to_string(), span: Span::new(0, 0, 1, 1) }.to_diagnostic();
        return loader.failed(Stage::Parse, vec![diagnostic], false);
    }
    let linked = loader.load_imports();

    // Errors of the files that are part of the program, lexical ones first.
    for stage in [Stage::Lex, Stage::Parse] {
        let diagnostics: Vec<Diagnostic> = loader
            .modules
            .iter_mut()
            .filter(|m| m.included && m.stage == stage)
            .flat_map(|m| std::mem::take(&mut m.diagnostics))
            .collect();
        if !diagnostics.is_empty() {
            return loader.failed(stage, diagnostics, linked);
        }
    }

    // A `package` line names the module the file is.
    let source_text = loader.map.files()[0].source.clone();
    let mut errors = ErrorManager::new(source_text.clone());
    for module in loader.modules.iter().filter(|m| m.included) {
        let Some(package) = module.program.as_ref().and_then(|p| p.package) else { continue };
        let declared = package.path.join(".");
        if declared != module.name {
            errors.add_name_error(NameError::PackageMismatch {
                declared,
                expected: module.name.clone(),
                span: package.span,
            });
        }
    }

    let mut scopes = Scopes::new();
    let mut program = if linked {
        let units: Vec<Unit<'ast>> = loader
            .modules
            .iter()
            .filter_map(|m| {
                let program = m.program.clone()?;
                Some(Unit { name: m.name.clone(), program, included: m.included })
            })
            .collect();
        let entry_program = units[0].program.clone();
        let (items, in_scope) = Linker::new(arena, units).link(&mut errors);
        scopes = in_scope;
        Program { package: None, imports: &[], items: arena.alloc_slice_clone(&items), span: entry_program.span }
    } else {
        match loader.modules[0].program.clone() {
            Some(program) => program,
            None => return loader.failed(Stage::Parse, Vec::new(), linked),
        }
    };
    if errors.has_errors() {
        let diagnostics = drain(&mut errors);
        return loader.failed(Stage::Sema, diagnostics, linked);
    }
    crate::prelude::inject(arena, &mut program);

    let sema = match ubel_stratum::sema::analyse(&program, arena, source_text) {
        Ok(sema) => sema,
        Err(mut errors) => {
            let diagnostics = drain(&mut errors);
            return loader.failed(Stage::Sema, diagnostics, linked);
        }
    };
    if linked {
        let private: Vec<Diagnostic> = visibility::check(&program, &sema, &loader.map, &scopes)
            .iter()
            .map(|e| e.to_diagnostic())
            .collect();
        if !private.is_empty() {
            return loader.failed(Stage::Sema, private, linked);
        }
    }
    Project {
        report: ProjectReport { stage: Stage::Clean, diagnostics: Vec::new(), warnings: loader.warnings, map: loader.map, linked },
        checked: Some(Checked { program, sema }),
    }
}

/// One file that was read.
struct Loaded<'ast> {
    name: String,
    program: Option<Program<'ast>>,
    /// Lexical or parse errors, and which of the two.
    diagnostics: Vec<Diagnostic>,
    stage: Stage,
    /// Summoned, directly or not, so part of the program.
    included: bool,
    /// Excluded from the module graph by a false package-line `@cfg`.
    dropped: bool,
}

struct Loader<'ast, 's, 'c> {
    arena: &'ast AstArena,
    sources: &'s dyn SourceProvider,
    map: SourceMap,
    modules: Vec<Loaded<'ast>>,
    by_name: HashMap<String, usize>,
    cfg: &'c CfgContext,
    warnings: Vec<Diagnostic>,
}

impl<'ast, 's, 'c> Loader<'ast, 's, 'c> {
    fn new(arena: &'ast AstArena, sources: &'s dyn SourceProvider, cfg: &'c CfgContext) -> Self {
        let (map, modules, by_name) = (SourceMap::default(), Vec::new(), HashMap::new());
        Loader { arena, sources, map, modules, by_name, cfg, warnings: Vec::new() }
    }

    /// Read and parse `path` as module `name`; `None` when there is no file or
    /// when a non-entry module was dropped by its package-line `@cfg`.
    fn read(&mut self, name: &str, path: &str) -> Option<usize> {
        if let Some(&at) = self.by_name.get(name) {
            return (!self.modules[at].dropped).then_some(at);
        }
        let source = self.sources.read(path)?;
        let file = self.map.add(name.to_string(), path.to_string(), source.clone());
        let base = self.map.files()[file].base;

        let mut module = Loaded {
            name: name.to_string(),
            program: None,
            diagnostics: Vec::new(),
            stage: Stage::Clean,
            included: self.modules.is_empty(),
            dropped: false,
        };
        let is_entry = self.modules.is_empty();
        match ubel_stratum::lexer::tokenize(&source) {
            Ok(mut tokens) => {
                source::shift(&mut tokens, base);
                match crate::Parser::new(self.arena, &tokens, source).parse_program() {
                    Ok(mut program) => {
                        let out = filter_program_with_cfg(self.arena, &mut program, self.cfg, is_entry);
                        let mut warns: Vec<Diagnostic> = out.warnings.iter().map(|w| w.to_diagnostic()).collect();
                        relocate(&mut warns, base);
                        self.warnings.extend(warns);
                        if !out.errors.is_empty() {
                            module.stage = Stage::Parse;
                            module.diagnostics = out.errors.iter().map(|e| e.to_diagnostic()).collect();
                            relocate(&mut module.diagnostics, base);
                        } else if !out.kept_module {
                            module.dropped = true;
                            module.included = false;
                        } else {
                            module.program = Some(program);
                        }
                    }
                    Err(mut errors) => {
                        module.stage = Stage::Parse;
                        module.diagnostics = drain(&mut errors);
                        // The end of a file has no token to take an offset from.
                        relocate(&mut module.diagnostics, base);
                    }
                }
            }
            Err(mut errors) => {
                module.stage = Stage::Lex;
                module.diagnostics = drain(&mut errors);
                relocate(&mut module.diagnostics, base);
            }
        }
        let dropped = module.dropped;
        let at = self.modules.len();
        self.modules.push(module);
        self.by_name.insert(name.to_string(), at);
        (!dropped).then_some(at)
    }

    fn module(&mut self, path: &[&str]) -> Option<usize> {
        let name = path.join(".");
        let file = format!("{}.ubl", path.join("/"));
        self.read(&name, &file)
    }

    /// Read everything the entry module summons. Returns whether any import
    /// names a file, which is what makes the program linked.
    fn load_imports(&mut self) -> bool {
        let mut linked = false;
        let mut queue = VecDeque::from([0usize]);
        while let Some(at) = queue.pop_front() {
            let Some(program) = self.modules[at].program.clone() else { continue };
            for import in program.imports {
                let target = match import.kind {
                    ImportKind::Summon { path, .. } if path.first() != Some(&STD_ROOT) => {
                        // The whole path as a module, else its parent with
                        // the last part as an item. The parent is read either
                        // way, to see whether the path is ambiguous.
                        let whole = self.module(path);
                        let parent = if path.len() > 1 { self.module(&path[..path.len() - 1]) } else { None };
                        whole.or(parent)
                    }
                    ImportKind::FromSummon { module_path, .. } if module_path.first() != Some(&STD_ROOT) => {
                        self.module(module_path)
                    }
                    _ => None,
                };
                if let Some(target) = target {
                    linked = true;
                    if !self.modules[target].included {
                        self.modules[target].included = true;
                        queue.push_back(target);
                    }
                }
            }
        }
        linked
    }

    fn failed(self, stage: Stage, mut diagnostics: Vec<Diagnostic>, linked: bool) -> Project<'ast> {
        if linked {
            // Items of the entry module read as they are written.
            if let Some(entry) = self.map.files().first().map(|f| f.module.clone()) {
                for d in &mut diagnostics {
                    unqualify(&mut d.message, &entry);
                    d.primary_label.iter_mut().for_each(|t| unqualify(t, &entry));
                    d.suggestion.iter_mut().for_each(|t| unqualify(t, &entry));
                    d.secondary.iter_mut().for_each(|(_, t)| unqualify(t, &entry));
                }
            }
        }
        Project { report: ProjectReport { stage, diagnostics, warnings: self.warnings, map: self.map, linked }, checked: None }
    }
}

fn relocate(diagnostics: &mut [Diagnostic], base: usize) {
    for d in diagnostics {
        for span in std::iter::once(&mut d.primary_span).chain(d.secondary.iter_mut().map(|(s, _)| s)) {
            if span.start < base {
                span.start += base;
                span.end += base;
            }
        }
    }
}

/// Removes `entry::` where it starts a name.
fn unqualify(text: &mut String, entry: &str) {
    let prefix = format!("{}::", entry);
    let mut from = 0;
    while let Some(found) = text[from..].find(&prefix) {
        let at = from + found;
        let inside = text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
        if inside {
            from = at + prefix.len();
        } else {
            text.replace_range(at..at + prefix.len(), "");
            from = at;
        }
    }
}
