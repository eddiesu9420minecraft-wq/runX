//! runX 編譯器函式庫。
//!
//! 編譯流程：
//! ```text
//! 原始碼 ─lexer→ Token ─parser→ AST ─typeck（語意分析＋型別檢查）→ Typed AST ─ir→ runX IR
//!        ─codegen (Cranelift)→ 目的檔 ─linker→ 原生執行檔
//! ```

pub mod artifact;
pub mod ast;
pub mod codegen;
pub mod dap;
pub mod diagnostic;
pub mod fmt;
pub mod ir;
pub mod lexer;
pub mod linker;
pub mod log;
pub mod lsp;
pub mod modules;
pub mod parser;
pub mod project;
pub mod rpc;
pub mod stdlib;
pub mod target;
pub mod typeck;
pub mod types;

pub use diagnostic::{Diagnostic, Severity, Span};
pub use target::Target;

/// runX 語言版本。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// An absolute, normalized path without the Windows verbatim (`\\?\`) prefix (what debuggers
/// and editors compare source paths against).
pub fn absolute_path(p: &std::path::Path) -> std::path::PathBuf {
    let abs = std::fs::canonicalize(p)
        .or_else(|_| std::path::absolute(p))
        .unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => std::path::PathBuf::from(rest),
        _ => abs,
    }
}

/// 前端的編譯結果。
#[derive(Debug)]
pub struct Compiled {
    pub ir: ir::IrModule,
    /// 不影響編譯的警告（例如已淘汰的語法）
    pub warnings: Vec<Diagnostic>,
}

/// 前端：原始碼 → 經型別檢查的 IR。
///
/// 失敗時回傳的清單包含所有錯誤，以及目前為止產生的警告（排在錯誤之後）。
pub fn compile(source: &str) -> Result<Compiled, Vec<Diagnostic>> {
    compile_timed(source).0
}

/// Front-end options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompileOptions {
    /// Keep source positions in the IR (`Inst::Line`) for debug information.
    pub debug: bool,
}

/// Measured duration of each front-end phase (phases that did not run stay `None`).
#[derive(Debug, Default, Clone, Copy)]
pub struct PhaseTimes {
    pub lex: Option<std::time::Duration>,
    pub parse: Option<std::time::Duration>,
    pub check: Option<std::time::Duration>,
    pub lower: Option<std::time::Duration>,
    /// Number of tokens produced by the lexer.
    pub tokens: usize,
}

/// Like [`compile`], also returning the real time spent in each phase.
pub fn compile_timed(source: &str) -> (Result<Compiled, Vec<Diagnostic>>, PhaseTimes) {
    compile_timed_with(source, CompileOptions::default())
}

/// Like [`compile_timed`], with options.
pub fn compile_timed_with(
    source: &str,
    opts: CompileOptions,
) -> (Result<Compiled, Vec<Diagnostic>>, PhaseTimes) {
    // Modules of an in-memory source resolve relative to the current directory.
    let entry = std::env::current_dir().unwrap_or_default().join("main.rux");
    let (r, t, _) = compile_source_timed(&entry, source, opts, &modules::read_disk);
    (r, t)
}

/// Compile the file at `path` (whose text is `source`) and the modules it imports.
pub fn compile_source_timed(
    path: &std::path::Path,
    source: &str,
    opts: CompileOptions,
    read: &dyn Fn(&std::path::Path) -> std::io::Result<String>,
) -> (
    Result<Compiled, Vec<Diagnostic>>,
    PhaseTimes,
    modules::Sources,
) {
    use std::time::Instant;
    let mut t = PhaseTimes::default();
    let (units, sources, lex_errors, parse_errors, lt) = modules::load_units(path, source, read);
    t.lex = Some(lt.lex);
    t.tokens = lt.tokens;
    if !lex_errors.is_empty() {
        let mut all = lex_errors;
        all.extend(parse_errors);
        return (Err(all), t, sources);
    }
    t.parse = Some(lt.parse);
    if !parse_errors.is_empty() {
        return (Err(parse_errors), t, sources);
    }
    let warnings: Vec<Diagnostic> = units
        .iter()
        .flat_map(|u| u.program.warnings.clone())
        .collect();
    let start = Instant::now();
    let (typed, _) = typeck::check_units(&units, typeck::CheckOptions { lines: opts.debug });
    t.check = Some(start.elapsed());
    match typed {
        Ok(typed) => {
            let start = Instant::now();
            let ir = ir::lower(&typed);
            t.lower = Some(start.elapsed());
            (
                Ok(Compiled {
                    ir,
                    warnings: typed.warnings,
                }),
                t,
                sources,
            )
        }
        Err(mut errors) => {
            errors.extend(warnings);
            (Err(errors), t, sources)
        }
    }
}

/// Result of [`analyze`]: what an editor needs about one source file.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    /// Errors and warnings (lexer, parser, then type checker), in every file.
    pub diagnostics: Vec<Diagnostic>,
    /// Definitions and resolved uses (empty when the file cannot be tokenized).
    pub index: typeck::SymbolIndex,
    /// The parsed program of the file itself (possibly partial).
    pub program: Option<ast::Program>,
    /// The file (index 0) and the modules it imports.
    pub sources: modules::Sources,
}

/// Analyze a file for an editor: never stops at the first error. Type errors are
/// reported only when every file parses (a broken parse would cause follow-up
/// errors), but the symbol index is built from whatever parsed.
pub fn analyze(source: &str) -> Analysis {
    let entry = std::env::current_dir().unwrap_or_default().join("main.rux");
    analyze_path(&entry, source, &modules::read_disk)
}

/// Like [`analyze`] for the file at `path`; imported modules are read with `read`.
pub fn analyze_path(
    path: &std::path::Path,
    source: &str,
    read: &dyn Fn(&std::path::Path) -> std::io::Result<String>,
) -> Analysis {
    let (units, sources, lex_errors, parse_errors, _) = modules::load_units(path, source, read);
    let file0_lex_failed = lex_errors.iter().any(|d| d.span.file == 0);
    let (typed, index) = typeck::check_units(&units, typeck::CheckOptions::default());
    let warnings: Vec<Diagnostic> = units
        .iter()
        .flat_map(|u| u.program.warnings.clone())
        .collect();
    let mut diagnostics = lex_errors;
    diagnostics.extend(parse_errors);
    if diagnostics.is_empty() {
        match typed {
            Ok(t) => diagnostics.extend(t.warnings),
            Err(e) => {
                diagnostics.extend(e);
                diagnostics.extend(warnings);
            }
        }
    } else {
        diagnostics.extend(warnings);
    }
    Analysis {
        diagnostics,
        index: if file0_lex_failed {
            Default::default()
        } else {
            index
        },
        program: if file0_lex_failed {
            None
        } else {
            units.into_iter().next().map(|u| u.program)
        },
        sources,
    }
}

/// 前端：原始碼 → IR（忽略警告；v0.0.1 相容 API）。
pub fn compile_to_ir(source: &str) -> Result<ir::IrModule, Vec<Diagnostic>> {
    compile(source)
        .map(|c| c.ir)
        .map_err(|d| d.into_iter().filter(Diagnostic::is_error).collect())
}
