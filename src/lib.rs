//! runX 編譯器函式庫。
//!
//! 編譯流程：
//! ```text
//! 原始碼 ─lexer→ Token ─parser→ AST ─typeck→ Typed AST ─ir→ runX IR
//!        ─codegen (Cranelift)→ 目的檔 ─linker→ 原生執行檔
//! ```

pub mod ast;
pub mod codegen;
pub mod diagnostic;
pub mod ir;
pub mod lexer;
pub mod linker;
pub mod parser;
pub mod stdlib;
pub mod target;
pub mod typeck;
pub mod types;

pub use diagnostic::{Diagnostic, Span};
pub use target::Target;

/// runX 語言版本。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 前端：原始碼 → 經型別檢查的 IR。
pub fn compile_to_ir(source: &str) -> Result<ir::IrModule, Vec<Diagnostic>> {
    let tokens = lexer::lex(source)?;
    let program = parser::parse(tokens)?;
    let typed = typeck::check(&program)?;
    Ok(ir::lower(&typed))
}
