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
    /// Library name (`io`), or the module name (file stem) for `--init using "util.rux"`.
    pub library: Ident,
    /// `--init using "<path>"`: a runX module file, relative to this file.
    pub path: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub inits: Vec<InitDirective>,
    /// 自訂函數（依原始碼順序）
    pub functions: Vec<FunctionDecl>,
    /// Module-level (global) variables, in source order.
    pub globals: Vec<GlobalDecl>,
    /// `extern "<library>" <name>(<params>) -> <type>`: C functions.
    pub externs: Vec<ExternDecl>,
    /// `struct <Name> { <type> <field> … }`
    pub structs: Vec<StructDecl>,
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

/// `struct <Name> { <type> <field> … }`: a record type (a reference, like arrays).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructDecl {
    pub name: Ident,
    /// (type, field name) in declaration order.
    pub fields: Vec<Param>,
}

/// `extern "<library or object file>" <name>(<params>) -> <type>`: a function with
/// the C calling convention, implemented outside runX.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternDecl {
    /// `"kernel32"`, `"m"` (a library) or `"native/add.o"` (an object or archive file).
    pub library: String,
    pub library_span: Span,
    /// The C symbol name (also the runX name).
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<Ident>,
}

/// `<type> <name> = <constant expression>` at the top level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalDecl {
    pub ty: Ident,
    pub name: Ident,
    pub value: Expr,
    /// `const <type> <name> = <expr>`: a compile-time constant (no storage, read-only).
    pub constant: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub ty: Ident,
    pub name: Ident,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stmt {
    /// `<type> <name> = <expr>`
    VarDecl {
        ty: Ident,
        name: Ident,
        value: Expr,
        /// `const <type> <name> = <expr>`: cannot be reassigned.
        constant: bool,
    },
    /// `<name> = <expr>`, or a compound assignment `<name> <op>= <expr>`
    Assign {
        name: Ident,
        /// `Some(op)` for `+=`, `-=`, `*=`, `/=`, `%=`
        op: Option<BinOp>,
        value: Expr,
    },
    /// `<variable>.<field> = <expr>` or a compound assignment
    FieldAssign {
        /// The struct value (`p` in `p.x = 1`, `p.pos` in `p.pos.x = 1`).
        object: Expr,
        field: Ident,
        op: Option<BinOp>,
        value: Expr,
    },
    /// `<array>[<index>] = <expr>` or a compound assignment (`+=`, …)
    IndexAssign {
        target: Ident,
        index: Expr,
        op: Option<BinOp>,
        value: Expr,
    },
    /// `return` 或 `return <expr>`
    Return {
        value: Option<Expr>,
        span: Span,
    },
    /// `if <cond> { … } else if <cond> { … } else { … }`
    /// (an `else if` is an `If` statement as the only element of `else_body`)
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
        span: Span,
    },
    /// `while <cond> { … }`
    While {
        cond: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `for <var> in <start>..<end> { … }` / `..=`
    For {
        var: Ident,
        start: Expr,
        end: Expr,
        inclusive: bool,
        body: Vec<Stmt>,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    /// 運算式陳述，例如 `io.print(x)`
    Expr(Expr),
}

impl Stmt {
    /// Where the statement starts (used for warnings).
    pub fn span(&self) -> Span {
        match self {
            Stmt::VarDecl { ty, .. } => ty.span,
            Stmt::Assign { name, .. } => name.span,
            Stmt::IndexAssign { target, .. } => target.span,
            Stmt::FieldAssign { object, .. } => object.span,
            Stmt::Return { span, .. }
            | Stmt::If { span, .. }
            | Stmt::While { span, .. }
            | Stmt::For { span, .. }
            | Stmt::Break(span)
            | Stmt::Continue(span) => *span,
            Stmt::Expr(e) => e.span,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    /// `%`: remainder (truncated, the sign follows the dividend)
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// `&&` (short-circuit)
    And,
    /// `||` (short-circuit)
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }

    pub fn is_arithmetic(self) -> bool {
        matches!(
            self,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
        )
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    pub fn is_logical(self) -> bool {
        matches!(self, BinOp::And | BinOp::Or)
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
    Bool(bool),
    Str(String),
    Var(String),
    Neg(Box<Expr>),
    /// `!x`
    Not(Box<Expr>),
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
    /// `[a, b, c]`: a new array with these elements.
    ArrayLit(Vec<Expr>),
    /// `<expr>.<field>` after another `.` or `[ ]` (e.g. `p.pos.x`, `ps[0].x`)
    Field {
        base: Box<Expr>,
        field: Ident,
    },
    /// `<array>[<index>]`
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// `<module>.<name>`: a constant or global variable of an imported module.
    Member {
        base: Ident,
        member: Ident,
    },
    /// 自訂函數或全域函式（如 `shell`）：`<function>(<args>)`
    FnCall {
        function: Ident,
        args: Vec<Expr>,
    },
}
