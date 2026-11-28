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
    use std::time::Instant;
    let mut t = PhaseTimes::default();
    let start = Instant::now();
    let tokens = lexer::lex(source);
    t.lex = Some(start.elapsed());
    let tokens = match tokens {
        Ok(tokens) => tokens,
        Err(e) => return (Err(e), t),
    };
    t.tokens = tokens.len();
    let start = Instant::now();
    let program = parser::parse(tokens);
    t.parse = Some(start.elapsed());
    let program = match program {
        Ok(p) => p,
        Err(e) => return (Err(e), t),
    };
    let warnings = program.warnings.clone();
    let start = Instant::now();
    let typed = typeck::check_with(&program, typeck::CheckOptions { lines: opts.debug });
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
            )
        }
        Err(mut errors) => {
            errors.extend(warnings);
            (Err(errors), t)
        }
    }
}

/// Result of [`analyze`]: what an editor needs about one source file.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    /// Errors and warnings (lexer, parser, then type checker).
    pub diagnostics: Vec<Diagnostic>,
    /// Definitions and resolved uses (empty when the file cannot be tokenized).
    pub index: typeck::SymbolIndex,
    /// The parsed program (possibly partial), if the file could be tokenized.
    pub program: Option<ast::Program>,
}

/// Analyze a file for an editor: never stops at the first error. Type errors are
/// reported only when the file parses (a broken parse would cause follow-up errors),
/// but the symbol index is built from whatever parsed.
pub fn analyze(source: &str) -> Analysis {
    let tokens = match lexer::lex(source) {
        Ok(t) => t,
        Err(diagnostics) => {
            return Analysis {
                diagnostics,
                ..Analysis::default()
            };
        }
    };
    let (program, parse_errors) = parser::parse_partial(tokens);
    let (typed, index) = typeck::check_indexed(&program, typeck::CheckOptions::default());
    let mut diagnostics = parse_errors;
    if diagnostics.is_empty() {
        match typed {
            Ok(t) => diagnostics.extend(t.warnings),
            Err(e) => {
                diagnostics.extend(e);
                diagnostics.extend(program.warnings.clone());
            }
        }
    } else {
        diagnostics.extend(program.warnings.clone());
    }
    Analysis {
        diagnostics,
        index,
        program: Some(program),
    }
}

/// 前端：原始碼 → IR（忽略警告；v0.0.1 相容 API）。
pub fn compile_to_ir(source: &str) -> Result<ir::IrModule, Vec<Diagnostic>> {
    compile(source)
        .map(|c| c.ir)
        .map_err(|d| d.into_iter().filter(Diagnostic::is_error).collect())
}
