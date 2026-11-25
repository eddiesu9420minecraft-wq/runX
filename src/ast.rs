//! 抽象語法樹（AST）。

use crate::diagnostic::{Diagnostic, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// `--init using <library>`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitDirective {
    pub library: Ident,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub inits: Vec<InitDirective>,
    /// 自訂函數（依原始碼順序）
    pub functions: Vec<FunctionDecl>,
    /// 執行順序：單行 `--run` 指令與 `--main` 區塊的位置，依原始碼順序排列
    pub entry: Vec<EntryItem>,
    /// `--main` … `--end` 區塊（或已淘汰的 `--run` … `--end`）的陳述句
    pub body: Vec<Stmt>,
    /// 語法分析階段產生的警告（例如已淘汰的語法）
    pub warnings: Vec<Diagnostic>,
}

/// 程式進入點要依序執行的項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryItem {
    /// 單行 `--run <函數>`、`--run <函數>(<參數>)`、`--run shell(<指令>)`
    Run(RunDirective),
    /// `--main` 區塊所在的位置（內容在 `Program::body`）
    Main(Span),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunDirective {
    /// 要執行的目標：`ExprKind::Var`（省略括號的無參數函數）或 `ExprKind::FnCall`
    pub target: Expr,
    pub span: Span,
}

/// `<名稱>(<參數>) -> <回傳型別> { … }`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    /// None 表示 void
    pub ret: Option<Ident>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub ty: Ident,
    pub name: Ident,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stmt {
    /// `<type> <name> = <expr>`
    VarDecl { ty: Ident, name: Ident, value: Expr },
    /// `<name> = <expr>`
    Assign { name: Ident, value: Expr },
    /// `return` 或 `return <expr>`
    Return { value: Option<Expr>, span: Span },
    /// 運算式陳述，例如 `io.print(x)`
    Expr(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Int(i64),
    Str(String),
    Var(String),
    Neg(Box<Expr>),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 函式庫函式：`<library>.<function>(<args>)`
    Call {
        library: Ident,
        function: Ident,
        args: Vec<Expr>,
    },
    /// 自訂函數或全域函式（如 `shell`）：`<function>(<args>)`
    FnCall {
        function: Ident,
        args: Vec<Expr>,
    },
}
