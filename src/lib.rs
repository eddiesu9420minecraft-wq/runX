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
pub mod diagnostic;
pub mod ir;
pub mod lexer;
pub mod linker;
pub mod parser;
pub mod project;
pub mod stdlib;
pub mod target;
pub mod typeck;
pub mod types;

pub use diagnostic::{Diagnostic, Severity, Span};
pub use target::Target;

/// runX 語言版本。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
    let tokens = lexer::lex(source)?;
    let program = parser::parse(tokens)?;
    let warnings = program.warnings.clone();
    match typeck::check(&program) {
        Ok(typed) => Ok(Compiled {
            ir: ir::lower(&typed),
            warnings: typed.warnings,
        }),
        Err(mut errors) => {
            errors.extend(warnings);
            Err(errors)
        }
    }
}

/// 前端：原始碼 → IR（忽略警告；v0.0.1 相容 API）。
pub fn compile_to_ir(source: &str) -> Result<ir::IrModule, Vec<Diagnostic>> {
    compile(source)
        .map(|c| c.ir)
        .map_err(|d| d.into_iter().filter(Diagnostic::is_error).collect())
}
