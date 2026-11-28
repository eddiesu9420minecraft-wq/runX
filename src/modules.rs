//! Multi-file programs: `--init using "<file>.rux"` loads a runX module.
//!
//! - The path is relative to the importing file; the module is named after the
//!   file stem (`"lib/math.rux"` → `math`) and used as `math.add(1, 2)` or
//!   `math.PI`-style `math.<constant or global>`.
//! - A module may import other modules (each file is loaded once; cycles are fine).
//! - A module cannot contain `--main` or `--run` (E0231); a missing file is E0232;
//!   an invalid or duplicate module name is E0234.
//! - Every span carries the index of its file (`Span::file`); [`Sources`] maps it
//!   back to the path and text for diagnostics, the debugger and editors.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::ast::{EntryItem, Program};
use crate::diagnostic::{Diagnostic, Span};
use crate::typeck::Unit;
use crate::{lexer, parser, stdlib};

/// The source files of a program; `Span::file` indexes `files`.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub files: Vec<(PathBuf, String)>,
}

impl Sources {
    pub fn path(&self, file: u16) -> Option<&Path> {
        self.files.get(file as usize).map(|f| f.0.as_path())
    }

    pub fn text(&self, file: u16) -> &str {
        self.files
            .get(file as usize)
            .map(|f| f.1.as_str())
            .unwrap_or("")
    }

    /// Render a diagnostic against the file it belongs to. `entry_name` is how the
    /// entry file (index 0) is shown (as the user typed it).
    pub fn render(&self, d: &Diagnostic, entry_name: &str, color: bool) -> String {
        let name = if d.span.file == 0 {
            entry_name.to_string()
        } else {
            self.path(d.span.file)
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        d.render_styled(&name, self.text(d.span.file), color)
    }
}

/// Time spent reading, lexing and parsing all files.
#[derive(Debug, Default, Clone, Copy)]
pub struct LoadTimes {
    pub lex: Duration,
    pub parse: Duration,
    pub tokens: usize,
}

fn empty_program() -> Program {
    Program {
        inits: Vec::new(),
        functions: Vec::new(),
        globals: Vec::new(),
        externs: Vec::new(),
        structs: Vec::new(),
        entry: Vec::new(),
        body: Vec::new(),
        warnings: Vec::new(),
    }
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_alphabetic() || f == '_')
        && c.all(|c| c.is_alphanumeric() || c == '_')
}

/// Load the entry file and every module it imports (transitively).
///
/// Returns the units (index 0 = entry), their sources, lexer errors (which stop
/// compilation), parser and module errors, and timings. `read` reads a module file.
pub fn load_units(
    entry: &Path,
    text: &str,
    read: &dyn Fn(&Path) -> std::io::Result<String>,
) -> (
    Vec<Unit>,
    Sources,
    Vec<Diagnostic>,
    Vec<Diagnostic>,
    LoadTimes,
) {
    let mut sources = Sources::default();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    let entry = crate::absolute_path(entry);
    by_path.insert(entry.clone(), 0);
    sources.files.push((entry, text.to_string()));
    let mut units: Vec<Unit> = Vec::new();
    let mut lex_errors = Vec::new();
    let mut errors = Vec::new();
    let mut times = LoadTimes::default();
    let mut i = 0;
    while i < sources.files.len() {
        let (path, text) = sources.files[i].clone();
        let file = i as u16;
        let t = Instant::now();
        let tokens = lexer::lex_file(&text, file);
        times.lex += t.elapsed();
        let program = match tokens {
            Err(e) => {
                lex_errors.extend(e);
                empty_program()
            }
            Ok(tokens) => {
                times.tokens += tokens.len();
                let t = Instant::now();
                let (program, mut errs) = parser::parse_partial(tokens);
                times.parse += t.elapsed();
                if i > 0 {
                    // A module has nothing to run by itself.
                    errs.retain(|d| d.code != "E0102");
                    if let Some(item) = program.entry.first() {
                        let span = match item {
                            EntryItem::Main(s) => *s,
                            EntryItem::Run(r) => r.span,
                        };
                        errs.push(
                            Diagnostic::new(
                                "E0231",
                                "a module cannot contain `--main` or `--run`",
                                span,
                            )
                            .with_help("modules only define functions, constants and globals; the importing file runs them"),
                        );
                    }
                }
                errors.extend(errs);
                program
            }
        };
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut imports = HashMap::new();
        for init in &program.inits {
            let Some(rel) = &init.path else { continue };
            let span: Span = init.library.span;
            let name = &init.library.name;
            if !rel.ends_with(".rux") {
                errors.push(Diagnostic::new(
                    "E0232",
                    format!("module `{rel}` must be a `.rux` file"),
                    span,
                ));
                continue;
            }
            if !is_ident(name)
                || stdlib::LIBRARIES.contains(&name.as_str())
                || stdlib::reserved_library(name).is_some()
            {
                errors.push(
                    Diagnostic::new(
                        "E0234",
                        format!("`{name}` cannot be a module name"),
                        span,
                    )
                    .with_help("a module is named after its file; use a file name that is an identifier and not a standard library name (io, string, shell, ui)"),
                );
                continue;
            }
            if imports.contains_key(name) {
                errors.push(Diagnostic::new(
                    "E0234",
                    format!("module `{name}` is imported more than once"),
                    span,
                ));
                continue;
            }
            let target = crate::absolute_path(&dir.join(rel));
            let idx = match by_path.get(&target) {
                Some(&idx) => idx,
                None => match read(&target) {
                    Ok(t) => {
                        let idx = sources.files.len();
                        if idx >= 127 {
                            errors.push(Diagnostic::new(
                                "E0232",
                                "too many module files (at most 126)",
                                span,
                            ));
                            continue;
                        }
                        by_path.insert(target.clone(), idx);
                        sources.files.push((target, t));
                        idx
                    }
                    Err(e) => {
                        errors.push(
                            Diagnostic::new(
                                "E0232",
                                format!("cannot read module `{rel}`: {e}"),
                                span,
                            )
                            .with_help(format!(
                                "the path is relative to this file: {}",
                                target.display()
                            )),
                        );
                        continue;
                    }
                },
            };
            imports.insert(name.clone(), idx);
        }
        let name = if i == 0 {
            String::new()
        } else {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        units.push(Unit {
            name,
            program,
            imports,
        });
        i += 1;
    }
    (units, sources, lex_errors, errors, times)
}

/// Read a module from disk.
pub fn read_disk(p: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(p)
}
