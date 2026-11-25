//! 語意分析與靜態型別檢查：AST → 已標註型別的程式（typed AST）。
//!
//! 檢查分兩階段：
//! 1. 收集所有函數簽章（因此函數可以前向引用、互相呼叫與遞迴）。
//! 2. 逐一檢查函數本體、`--run` 指令與 `--main` 區塊；每個函數與 `--main` 都有獨立的作用域。

use std::collections::HashMap;

use crate::ast::{BinOp, EntryItem, Expr, ExprKind, FunctionDecl, Ident, Program, Stmt};
use crate::diagnostic::{Diagnostic, Span};
use crate::stdlib::{self, Builtin, Param};
use crate::types::Type;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedProgram {
    /// 自訂函數（索引即 `TExprKind::FnCall::func`）
    pub functions: Vec<TFunction>,
    /// 進入點（`--main` 區塊）的區域變數
    pub locals: Vec<Local>,
    /// 進入點依序執行的陳述句：`--run` 指令與 `--main` 區塊的內容
    pub body: Vec<TStmt>,
    pub warnings: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TFunction {
    pub name: String,
    /// 參數型別；參數同時也是 `locals` 的前幾個元素
    pub params: Vec<Type>,
    pub ret: Type,
    pub locals: Vec<Local>,
    pub body: Vec<TStmt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TStmt {
    /// 宣告並初始化區域變數
    Let {
        local: usize,
        value: TExpr,
    },
    Assign {
        local: usize,
        value: TExpr,
    },
    Expr(TExpr),
    Return(Option<TExpr>),
    /// `--run shell(…)`：執行 Shell 指令，結束碼非 0 時以該結束碼結束整個程式
    RunShell(TExpr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TExpr {
    pub kind: TExprKind,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TExprKind {
    Int(i64),
    Str(String),
    Local(usize),
    Neg(Box<TExpr>),
    Binary {
        op: BinOp,
        lhs: Box<TExpr>,
        rhs: Box<TExpr>,
    },
    Call {
        builtin: Builtin,
        args: Vec<TExpr>,
    },
    /// 呼叫自訂函數
    FnCall {
        func: usize,
        args: Vec<TExpr>,
    },
}

/// 函數簽章（第一階段收集）。
struct FnSig {
    name: String,
    params: Vec<Type>,
    ret: Type,
}

/// 目前正在檢查的程式碼位置。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    /// `--main` 區塊
    Main,
    /// `--run` 指令的參數（沒有任何區域變數）
    Run,
    /// 第 n 個函數
    Function(usize),
}

struct Checker {
    loaded: Vec<String>,
    sigs: Vec<FnSig>,
    fn_index: HashMap<String, usize>,
    context: Context,
    scope: HashMap<String, usize>,
    locals: Vec<Local>,
    errors: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
}

/// 不能拿來當函數名稱的保留字。
const RESERVED: &[&str] = &["int", "string", "void", "return", "using"];

impl Checker {
    fn err(&mut self, code: &'static str, msg: impl Into<String>, span: Span) {
        self.errors.push(Diagnostic::new(code, msg, span));
    }

    fn err_help(
        &mut self,
        code: &'static str,
        msg: impl Into<String>,
        span: Span,
        help: impl Into<String>,
    ) {
        self.errors
            .push(Diagnostic::new(code, msg, span).with_help(help));
    }

    fn is_loaded(&self, lib: &str) -> bool {
        self.loaded.iter().any(|l| l == lib)
    }

    fn resolve_type(&mut self, name: &str, span: Span) -> Option<Type> {
        match name {
            "int" => Some(Type::Int),
            "string" => {
                if !self.is_loaded("string") {
                    self.err_help(
                        "E0203",
                        "the `string` type requires the `string` library",
                        span,
                        "add `--init using string` at the top of the file",
                    );
                }
                Some(Type::Str)
            }
            other => {
                self.err_help(
                    "E0209",
                    format!("unknown type `{other}`"),
                    span,
                    "the available types are `int` and `string`",
                );
                None
            }
        }
    }

    /// 進入新的作用域（函數或 `--main`），回傳舊的狀態供之後還原。
    fn enter(&mut self, context: Context) -> (Context, HashMap<String, usize>, Vec<Local>) {
        let old = (
            self.context,
            std::mem::take(&mut self.scope),
            std::mem::take(&mut self.locals),
        );
        self.context = context;
        old
    }

    fn leave(&mut self, old: (Context, HashMap<String, usize>, Vec<Local>)) -> Vec<Local> {
        self.context = old.0;
        self.scope = old.1;
        std::mem::replace(&mut self.locals, old.2)
    }

    fn declare_local(&mut self, name: &str, ty: Type) -> usize {
        let id = self.locals.len();
        self.locals.push(Local {
            name: name.to_string(),
            ty,
        });
        self.scope.insert(name.to_string(), id);
        id
    }

    /// 檢查運算式並確保它有值（不是 void）。
    fn value(&mut self, e: &Expr) -> Option<TExpr> {
        let t = self.expr(e)?;
        if t.ty == Type::Void {
            self.err(
                "E0210",
                "this expression has no value (it returns `void`)",
                e.span,
            );
            return None;
        }
        Some(t)
    }

    /// 檢查呼叫參數的數量與型別。
    fn check_args(
        &mut self,
        what: &str,
        params: &[Param],
        args: &[Expr],
        span: Span,
    ) -> Option<Vec<TExpr>> {
        if args.len() != params.len() {
            self.err(
                "E0205",
                format!(
                    "{what} takes {} but {} supplied",
                    count(params.len(), "argument"),
                    supplied(args.len())
                ),
                span,
            );
            return None;
        }
        let mut targs = Vec::new();
        let mut ok = true;
        for (arg, param) in args.iter().zip(params) {
            let Some(t) = self.value(arg) else {
                ok = false;
                continue;
            };
            match param {
                Param::Printable => {}
                Param::Exact(want) if *want == t.ty => {}
                Param::Exact(want) => {
                    self.err(
                        "E0206",
                        format!("mismatched types: expected `{want}`, found `{}`", t.ty),
                        arg.span,
                    );
                    ok = false;
                }
            }
            targs.push(t);
        }
        ok.then_some(targs)
    }

    /// `name(args)`：自訂函數，或不需前綴的函式庫函式（`shell`）。
    fn fn_call(&mut self, function: &Ident, args: &[Expr], span: Span) -> Option<TExpr> {
        if let Some(&id) = self.fn_index.get(&function.name) {
            let params: Vec<Param> = self.sigs[id]
                .params
                .iter()
                .map(|t| Param::Exact(*t))
                .collect();
            let ret = self.sigs[id].ret;
            let what = format!("function `{}`", function.name);
            let targs = self.check_args(&what, &params, args, span)?;
            return Some(TExpr {
                kind: TExprKind::FnCall {
                    func: id,
                    args: targs,
                },
                ty: ret,
            });
        }
        if let Some((lib, sig)) = stdlib::lookup_global(&function.name) {
            if !self.is_loaded(lib) {
                self.err_help(
                    "E0203",
                    format!("library `{lib}` is not loaded"),
                    function.span,
                    format!("add `--init using {lib}` at the top of the file"),
                );
                return None;
            }
            let what = format!("`{}`", function.name);
            let targs = self.check_args(&what, sig.params, args, span)?;
            return Some(TExpr {
                kind: TExprKind::Call {
                    builtin: sig.builtin,
                    args: targs,
                },
                ty: sig.ret,
            });
        }
        self.err(
            "E0221",
            format!("cannot find function `{}` in this program", function.name),
            function.span,
        );
        None
    }

    fn expr(&mut self, e: &Expr) -> Option<TExpr> {
        match &e.kind {
            ExprKind::Int(v) => Some(TExpr {
                kind: TExprKind::Int(*v),
                ty: Type::Int,
            }),
            ExprKind::Str(s) => Some(TExpr {
                kind: TExprKind::Str(s.clone()),
                ty: Type::Str,
            }),
            ExprKind::Var(name) => match self.scope.get(name) {
                Some(&id) => Some(TExpr {
                    kind: TExprKind::Local(id),
                    ty: self.locals[id].ty,
                }),
                None => {
                    let msg = format!("cannot find variable `{name}` in this scope");
                    if self.fn_index.contains_key(name) {
                        self.err_help(
                            "E0207",
                            msg,
                            e.span,
                            format!("`{name}` is a function; call it with parentheses: `{name}()`"),
                        );
                    } else {
                        self.err("E0207", msg, e.span);
                    }
                    None
                }
            },
            ExprKind::Neg(inner) => {
                let inner_t = self.value(inner)?;
                if inner_t.ty != Type::Int {
                    self.err(
                        "E0211",
                        format!("cannot apply unary operator `-` to type `{}`", inner_t.ty),
                        e.span,
                    );
                    return None;
                }
                Some(TExpr {
                    kind: TExprKind::Neg(Box::new(inner_t)),
                    ty: Type::Int,
                })
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let (l, r) = (self.value(lhs), self.value(rhs));
                let (l, r) = (l?, r?);
                if l.ty != Type::Int || r.ty != Type::Int {
                    let msg = format!(
                        "cannot apply operator `{}` to `{}` and `{}`",
                        op.symbol(),
                        l.ty,
                        r.ty
                    );
                    if l.ty == Type::Str && r.ty == Type::Str && *op == BinOp::Add {
                        self.err_help(
                            "E0211",
                            msg,
                            e.span,
                            "string concatenation is not supported in runX v0.0.2",
                        );
                    } else {
                        self.err("E0211", msg, e.span);
                    }
                    return None;
                }
                Some(TExpr {
                    kind: TExprKind::Binary {
                        op: *op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    ty: Type::Int,
                })
            }
            ExprKind::FnCall { function, args } => self.fn_call(function, args, e.span),
            ExprKind::Call {
                library,
                function,
                args,
            } => {
                let lib = library.name.as_str();
                if !stdlib::LIBRARIES.contains(&lib) {
                    self.err("E0201", format!("unknown library `{lib}`"), library.span);
                    return None;
                }
                if !self.is_loaded(lib) {
                    self.err_help(
                        "E0203",
                        format!("library `{lib}` is not loaded"),
                        library.span,
                        format!("add `--init using {lib}` at the top of the file"),
                    );
                    return None;
                }
                let Some(sig) = stdlib::lookup(lib, &function.name) else {
                    let avail = backticked(stdlib::functions_of(lib));
                    self.err_help(
                        "E0204",
                        format!("library `{lib}` has no function named `{}`", function.name),
                        function.span,
                        format!("available functions in `{lib}`: {avail}"),
                    );
                    return None;
                };
                let what = format!("`{lib}.{}`", function.name);
                let targs = self.check_args(&what, sig.params, args, e.span)?;
                Some(TExpr {
                    kind: TExprKind::Call {
                        builtin: sig.builtin,
                        args: targs,
                    },
                    ty: sig.ret,
                })
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Option<TStmt> {
        match s {
            Stmt::VarDecl { ty, name, value } => {
                let declared = self.resolve_type(&ty.name, ty.span);
                let v = self.value(value);
                if self.scope.contains_key(&name.name) {
                    self.err(
                        "E0208",
                        format!("variable `{}` is already declared in this scope", name.name),
                        name.span,
                    );
                    return None;
                }
                let declared = declared?;
                // 即使初始值有錯也登記變數，避免後續產生連帶錯誤。
                let id = self.declare_local(&name.name, declared);
                let v = v?;
                if v.ty != declared {
                    self.err(
                        "E0206",
                        format!(
                            "mismatched types: `{}` is declared as `{declared}` but initialized with `{}`",
                            name.name, v.ty
                        ),
                        value.span,
                    );
                    return None;
                }
                Some(TStmt::Let {
                    local: id,
                    value: v,
                })
            }
            Stmt::Assign { name, value } => {
                let v = self.value(value);
                let Some(&id) = self.scope.get(&name.name) else {
                    self.err(
                        "E0207",
                        format!("cannot find variable `{}` in this scope", name.name),
                        name.span,
                    );
                    return None;
                };
                let v = v?;
                let want = self.locals[id].ty;
                if v.ty != want {
                    self.err(
                        "E0206",
                        format!("mismatched types: `{}` has type `{want}` but the assigned value is `{}`", name.name, v.ty),
                        value.span,
                    );
                    return None;
                }
                Some(TStmt::Assign {
                    local: id,
                    value: v,
                })
            }
            Stmt::Return { value, span } => {
                let Context::Function(id) = self.context else {
                    self.err("E0220", "`return` outside of a function", *span);
                    return None;
                };
                let want = self.sigs[id].ret;
                let fname = self.sigs[id].name.clone();
                match value {
                    None if want == Type::Void => Some(TStmt::Return(None)),
                    None => {
                        self.err(
                            "E0217",
                            format!("`return` without a value in function `{fname}`, which returns `{want}`"),
                            *span,
                        );
                        None
                    }
                    Some(v) if want == Type::Void => {
                        self.err_help(
                            "E0216",
                            format!(
                                "function `{fname}` has no return type and cannot return a value"
                            ),
                            v.span,
                            format!("declare a return type, e.g. `{fname}(…) -> int`"),
                        );
                        None
                    }
                    Some(v) => {
                        let t = self.value(v)?;
                        if t.ty != want {
                            self.err(
                                "E0218",
                                format!(
                                    "mismatched return type: function `{fname}` returns `{want}`, found `{}`",
                                    t.ty
                                ),
                                v.span,
                            );
                            return None;
                        }
                        Some(TStmt::Return(Some(t)))
                    }
                }
            }
            Stmt::Expr(e) => {
                if !matches!(e.kind, ExprKind::Call { .. } | ExprKind::FnCall { .. }) {
                    self.err_help(
                        "E0212",
                        "expression statement has no effect",
                        e.span,
                        "a statement must be a declaration, an assignment, `return` or a function call",
                    );
                    return None;
                }
                self.expr(e).map(TStmt::Expr)
            }
        }
    }

    /// 依序檢查陳述句；`return` 之後的陳述句會產生警告並被捨棄。
    fn stmts(&mut self, body: &[Stmt]) -> (Vec<TStmt>, bool) {
        let mut out = Vec::new();
        let mut returned = false;
        for s in body {
            if returned {
                let span = match s {
                    Stmt::VarDecl { ty, .. } => ty.span,
                    Stmt::Assign { name, .. } => name.span,
                    Stmt::Return { span, .. } => *span,
                    Stmt::Expr(e) => e.span,
                };
                self.warnings.push(Diagnostic::warning(
                    "W0002",
                    "unreachable code after `return`",
                    span,
                ));
                break;
            }
            if matches!(s, Stmt::Return { .. }) {
                returned = true;
            }
            if let Some(t) = self.stmt(s) {
                out.push(t);
            }
        }
        (out, returned)
    }

    /// 第一階段：登記函數簽章。
    fn declare_function(&mut self, f: &FunctionDecl) {
        let name = &f.name.name;
        if RESERVED.contains(&name.as_str()) || stdlib::LIBRARIES.contains(&name.as_str()) {
            self.err(
                "E0214",
                format!("`{name}` is a reserved word or standard library name and cannot be used as a function name"),
                f.name.span,
            );
        } else if self.fn_index.contains_key(name) {
            self.err(
                "E0213",
                format!("function `{name}` is defined multiple times"),
                f.name.span,
            );
        }
        let mut params = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for p in &f.params {
            if seen.contains(&p.name.name.as_str()) {
                self.err(
                    "E0208",
                    format!("parameter `{}` is declared more than once", p.name.name),
                    p.name.span,
                );
            }
            seen.push(&p.name.name);
            params.push(
                self.resolve_type(&p.ty.name, p.ty.span)
                    .unwrap_or(Type::Int),
            );
        }
        let ret = match &f.ret {
            None => Type::Void,
            Some(t) => self.resolve_type(&t.name, t.span).unwrap_or(Type::Int),
        };
        let id = self.sigs.len();
        self.sigs.push(FnSig {
            name: name.clone(),
            params,
            ret,
        });
        self.fn_index.entry(name.clone()).or_insert(id);
    }

    /// 第二階段：檢查函數本體。
    fn define_function(&mut self, id: usize, f: &FunctionDecl) -> TFunction {
        let old = self.enter(Context::Function(id));
        for (p, ty) in f.params.iter().zip(self.sigs[id].params.clone()) {
            if !self.scope.contains_key(&p.name.name) {
                self.declare_local(&p.name.name, ty);
            } else {
                // 重複的參數名稱已回報錯誤；仍保留位置讓參數數量一致。
                self.locals.push(Local {
                    name: p.name.name.clone(),
                    ty,
                });
            }
        }
        let (body, returned) = self.stmts(&f.body);
        let ret = self.sigs[id].ret;
        if ret != Type::Void && !returned {
            self.err(
                "E0219",
                format!(
                    "function `{}` declares return type `{ret}` but has no `return` statement",
                    f.name.name
                ),
                f.name.span,
            );
        }
        let locals = self.leave(old);
        TFunction {
            name: f.name.name.clone(),
            params: self.sigs[id].params.clone(),
            ret,
            locals,
            body,
        }
    }

    /// `--run <目標>`
    fn run_directive(&mut self, target: &Expr) -> Option<TStmt> {
        let old = self.enter(Context::Run);
        let result = match &target.kind {
            ExprKind::Var(name) => match self.fn_index.get(name) {
                Some(&id) if self.sigs[id].params.is_empty() => Some(TStmt::Expr(TExpr {
                    kind: TExprKind::FnCall {
                        func: id,
                        args: Vec::new(),
                    },
                    ty: self.sigs[id].ret,
                })),
                Some(&id) => {
                    let n = self.sigs[id].params.len();
                    self.err_help(
                        "E0205",
                        format!(
                            "function `{name}` takes {} but 0 arguments were supplied",
                            count(n, "argument")
                        ),
                        target.span,
                        format!("pass the arguments: `--run {name}(…)`"),
                    );
                    None
                }
                None => {
                    self.err(
                        "E0221",
                        format!("cannot find function `{name}` in this program"),
                        target.span,
                    );
                    None
                }
            },
            ExprKind::FnCall { function, args } => {
                self.fn_call(function, args, target.span)
                    .map(|call| match call.kind {
                        TExprKind::Call {
                            builtin: Builtin::Shell,
                            mut args,
                        } => TStmt::RunShell(args.remove(0)),
                        _ => TStmt::Expr(call),
                    })
            }
            _ => unreachable!("the parser only accepts function targets in `--run`"),
        };
        self.leave(old);
        result
    }
}

/// `1 argument` / `2 arguments`
fn count(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// `1 argument was` / `2 arguments were`
fn supplied(n: usize) -> String {
    if n == 1 {
        "1 argument was".to_string()
    } else {
        format!("{n} arguments were")
    }
}

/// `` `a`, `b`, `c` ``
fn backticked(items: &[&str]) -> String {
    items
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 對整個程式做語意分析與型別檢查。
pub fn check(program: &Program) -> Result<TypedProgram, Vec<Diagnostic>> {
    let mut c = Checker {
        loaded: Vec::new(),
        sigs: Vec::new(),
        fn_index: HashMap::new(),
        context: Context::Main,
        scope: HashMap::new(),
        locals: Vec::new(),
        errors: Vec::new(),
        warnings: program.warnings.clone(),
    };
    for init in &program.inits {
        let lib = &init.library;
        if !stdlib::LIBRARIES.contains(&lib.name.as_str()) {
            let avail = backticked(stdlib::LIBRARIES);
            c.err_help(
                "E0201",
                format!("unknown library `{}`", lib.name),
                lib.span,
                format!("available libraries: {avail}"),
            );
        } else if c.is_loaded(&lib.name) {
            c.err(
                "E0202",
                format!("library `{}` is loaded more than once", lib.name),
                lib.span,
            );
        } else {
            c.loaded.push(lib.name.clone());
        }
    }

    for f in &program.functions {
        c.declare_function(f);
    }
    let functions: Vec<TFunction> = program
        .functions
        .iter()
        .enumerate()
        .map(|(id, f)| c.define_function(id, f))
        .collect();

    let mut body = Vec::new();
    for item in &program.entry {
        match item {
            EntryItem::Run(r) => body.extend(c.run_directive(&r.target)),
            EntryItem::Main(_) => {
                c.context = Context::Main;
                let (stmts, _) = c.stmts(&program.body);
                body.extend(stmts);
            }
        }
    }

    if c.errors.is_empty() {
        Ok(TypedProgram {
            functions,
            locals: c.locals,
            body,
            warnings: c.warnings,
        })
    } else {
        Err(c.errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lexer::lex, parser::parse};

    fn check_src(src: &str) -> Result<TypedProgram, Vec<Diagnostic>> {
        check(&parse(lex(src).unwrap()).unwrap())
    }

    fn first_error(src: &str) -> (&'static str, u32, u32) {
        let e = check_src(src).unwrap_err();
        (e[0].code, e[0].span.line, e[0].span.col)
    }

    #[test]
    fn hello_world_checks() {
        let p = check_src(
            "--init using string\n--init using io\n--run\nstring m = \"hi\"\nio.print(m)\n--end",
        )
        .unwrap();
        assert_eq!(
            p.locals,
            vec![Local {
                name: "m".into(),
                ty: Type::Str
            }]
        );
        assert_eq!(p.body.len(), 2);
    }

    #[test]
    fn arithmetic_is_int() {
        let p = check_src("--init using io\n--run\nint a = 1 + 2 * -3\nio.print(a / 2)\n--end")
            .unwrap();
        assert!(matches!(&p.body[0], TStmt::Let { value, .. } if value.ty == Type::Int));
    }

    #[test]
    fn library_errors() {
        assert_eq!(
            first_error("--init using net\n--run\n--end"),
            ("E0201", 1, 14)
        );
        assert_eq!(
            first_error("--init using io\n--init using io\n--run\n--end"),
            ("E0202", 2, 14)
        );
        assert_eq!(first_error("--run\n  io.print(1)\n--end"), ("E0203", 2, 3));
        assert_eq!(
            first_error("--init using io\n--run\nio.show(1)\n--end"),
            ("E0204", 3, 4)
        );
        assert_eq!(
            first_error("--init using io\n--run\nio.print(1, 2)\n--end"),
            ("E0205", 3, 1)
        );
        assert_eq!(
            first_error("--run\nstring s = \"x\"\n--end"),
            ("E0203", 2, 1)
        );
    }

    #[test]
    fn type_errors() {
        assert_eq!(first_error("--run\nint a = \"x\"\n--end"), ("E0206", 2, 9));
        assert_eq!(
            first_error("--init using string\n--run\nstring s = 1 + 2\n--end"),
            ("E0206", 3, 12)
        );
        assert_eq!(
            first_error("--init using string\n--run\nint a = 1\nstring s = \"x\"\na = s\n--end"),
            ("E0206", 5, 5)
        );
        assert_eq!(
            first_error("--init using string\n--run\nint n = string.len(5)\n--end"),
            ("E0206", 3, 20)
        );
        assert_eq!(
            first_error("--init using string\n--run\nstring a = \"x\"\nint b = 1 + a\n--end"),
            ("E0211", 4, 9)
        );
        assert_eq!(first_error("--run\nint a = -\"x\"\n--end"), ("E0211", 2, 9));
        assert_eq!(first_error("--run\nfloat a = 1\n--end"), ("E0209", 2, 1));
        assert_eq!(
            first_error("--init using io\n--run\nint a = io.print(1)\n--end"),
            ("E0210", 3, 9)
        );
        assert_eq!(first_error("--run\n1 + 2\n--end"), ("E0212", 2, 1));
    }

    #[test]
    fn variable_errors() {
        assert_eq!(first_error("--run\nint a = b\n--end"), ("E0207", 2, 9));
        assert_eq!(first_error("--run\nint a = a\n--end"), ("E0207", 2, 9));
        assert_eq!(
            first_error("--run\nint a = 1\nint a = 2\n--end"),
            ("E0208", 3, 5)
        );
        assert_eq!(first_error("--run\nx = 2\n--end"), ("E0207", 2, 1));
    }

    #[test]
    fn collects_multiple_errors() {
        let e = check_src("--run\nint a = x\nint b = y\n--end").unwrap_err();
        assert_eq!(e.len(), 2);
    }

    // ───────────── v0.0.2：函數 ─────────────

    fn ok(src: &str) -> TypedProgram {
        check_src(src).unwrap_or_else(|e| panic!("{e:?}"))
    }

    #[test]
    fn functions_with_params_and_returns() {
        let p = ok("--init using io\n--init using string\n\
            add(int a, int b) -> int {\n  return a + b\n}\n\
            greet(string who) -> string {\n  return who\n}\n\
            hello {\n  io.print(greet(\"x\"))\n}\n\
            --main\n  io.print(add(1, 2))\n--end\n--run hello\n");
        assert_eq!(p.functions.len(), 3);
        assert_eq!(p.functions[0].params, vec![Type::Int, Type::Int]);
        assert_eq!(p.functions[0].ret, Type::Int);
        assert_eq!(p.functions[1].ret, Type::Str);
        assert_eq!(p.functions[2].ret, Type::Void);
        assert_eq!(p.body.len(), 2);
        assert!(matches!(
            &p.body[1],
            TStmt::Expr(TExpr {
                kind: TExprKind::FnCall { func: 2, .. },
                ..
            })
        ));
    }

    #[test]
    fn forward_reference_and_recursion() {
        ok("calculate(int x) -> int {\n  return multiply(x, 2)\n}\n\
            multiply(int a, int b) -> int {\n  return a * b\n}\n\
            forever(int n) -> int {\n  return forever(n + 1)\n}\n\
            --run calculate(1)\n");
    }

    #[test]
    fn scopes_are_isolated() {
        // 函數看不到 --main 的變數
        assert_eq!(
            first_error("f {\n  int y = x\n}\n--main\n  int x = 1\n  f()\n--end\n"),
            ("E0207", 2, 11)
        );
        // --main 看不到函數的區域變數與參數
        assert_eq!(
            first_error("f(int a) {\n  int b = a\n}\n--main\n  f(1)\n  int c = b\n--end\n"),
            ("E0207", 6, 11)
        );
        // 不同函數可以使用同名的區域變數
        ok(
            "f(int a) -> int {\n  int t = a\n  return t\n}\ng(int a) -> int {\n  int t = a * 2\n  return t\n}\n--run g(f(1))\n",
        );
        // --run 的參數看不到 --main 的變數
        assert_eq!(
            first_error("f(int a) {\n}\n--main\n  int x = 1\n--end\n--run f(x)\n"),
            ("E0207", 6, 9)
        );
    }

    #[test]
    fn call_errors() {
        let add = "add(int a, int b) -> int {\n  return a + b\n}\n";
        assert_eq!(
            first_error(&format!("{add}--run add(1)\n")),
            ("E0205", 4, 7)
        );
        assert_eq!(first_error(&format!("{add}--run add\n")), ("E0205", 4, 7));
        assert_eq!(
            first_error(&format!("{add}--run add(1, \"x\")\n")),
            ("E0206", 4, 14)
        );
        assert_eq!(first_error("--run nope\n"), ("E0221", 1, 7));
        assert_eq!(first_error("--main\n  nope(1)\n--end\n"), ("E0221", 2, 3));
        // 沒有括號就不是呼叫
        let e = check_src("f -> int {\n  return 1\n}\n--main\n  int a = f\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0207");
        assert!(
            e[0].help.as_deref().is_some_and(|h| h.contains("f()")),
            "{:?}",
            e[0].help
        );
    }

    #[test]
    fn return_errors() {
        assert_eq!(
            first_error("f -> int {\n  return \"x\"\n}\n--run f\n"),
            ("E0218", 2, 10)
        );
        assert_eq!(
            first_error("f {\n  return 1\n}\n--run f\n"),
            ("E0216", 2, 10)
        );
        assert_eq!(
            first_error("f -> int {\n  return\n}\n--run f\n"),
            ("E0217", 2, 3)
        );
        assert_eq!(first_error("f -> int {\n}\n--run f\n"), ("E0219", 1, 1));
        assert_eq!(first_error("--main\n  return\n--end\n"), ("E0220", 2, 3));
        // 回傳值為 void 的函數不能當值
        assert_eq!(
            first_error("f {\n}\n--main\n  int a = f()\n--end\n"),
            ("E0210", 4, 11)
        );
    }

    #[test]
    fn declaration_errors() {
        assert_eq!(first_error("f {\n}\nf {\n}\n--run f\n"), ("E0213", 3, 1));
        assert_eq!(first_error("shell {\n}\n--run shell\n"), ("E0214", 1, 1));
        assert_eq!(first_error("io {\n}\n--run io\n"), ("E0214", 1, 1));
        assert_eq!(
            first_error("f(int a, int a) {\n}\n--run f(1, 2)\n"),
            ("E0208", 1, 14)
        );
        assert_eq!(
            first_error("f(float a) {\n}\n--run f(1)\n"),
            ("E0209", 1, 3)
        );
        assert_eq!(
            first_error("f(string s) {\n}\n--run f(\"x\")\n"),
            ("E0203", 1, 3)
        );
    }

    #[test]
    fn unreachable_code_warns() {
        let p = ok("--init using io\nf -> int {\n  return 1\n  io.print(2)\n}\n--run f\n");
        assert_eq!(p.warnings.len(), 1);
        assert_eq!((p.warnings[0].code, p.warnings[0].span.line), ("W0002", 4));
        assert!(p.functions[0].body.len() == 1);
    }

    #[test]
    fn shell_run_and_call() {
        let p = ok(
            "--init using shell\n--run shell(\"echo 5\")\n--main\n  int code = shell(\"exit 3\")\n--end\n",
        );
        assert!(matches!(
            &p.body[0],
            TStmt::RunShell(TExpr { ty: Type::Str, .. })
        ));
        assert!(matches!(
            &p.body[1],
            TStmt::Let {
                value: TExpr {
                    kind: TExprKind::Call {
                        builtin: Builtin::Shell,
                        ..
                    },
                    ..
                },
                ..
            }
        ));
        assert_eq!(first_error("--run shell(\"echo\")\n"), ("E0203", 1, 7));
        assert_eq!(
            first_error("--init using shell\n--run shell(5)\n"),
            ("E0206", 2, 13)
        );
    }

    #[test]
    fn main_function_is_not_special() {
        // 名為 main 的函數不會自動執行
        let p = ok("--init using io\nmain {\n  io.print(1)\n}\n--main\n--end\n");
        assert!(p.body.is_empty());
    }
}
