//! 靜態型別檢查：AST → 已標註型別的程式（typed AST）。

use std::collections::HashMap;

use crate::ast::{BinOp, Expr, ExprKind, Program, Stmt};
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
}

struct Checker {
    loaded: Vec<String>,
    scope: HashMap<String, usize>,
    locals: Vec<Local>,
    errors: Vec<Diagnostic>,
}

impl Checker {
    fn err(&mut self, code: &'static str, msg: impl Into<String>, span: Span) {
        self.errors.push(Diagnostic::new(code, msg, span));
    }

    fn is_loaded(&self, lib: &str) -> bool {
        self.loaded.iter().any(|l| l == lib)
    }

    fn resolve_type(&mut self, name: &str, span: Span) -> Option<Type> {
        match name {
            "int" => Some(Type::Int),
            "string" => {
                if !self.is_loaded("string") {
                    self.err(
                        "E0203",
                        "使用 `string` 型別需要先載入函式庫：`--init using string`",
                        span,
                    );
                }
                Some(Type::Str)
            }
            other => {
                self.err(
                    "E0209",
                    format!("未知的型別 `{other}`（可用：int、string）"),
                    span,
                );
                None
            }
        }
    }

    /// 檢查運算式並確保它有值（不是 void）。
    fn value(&mut self, e: &Expr) -> Option<TExpr> {
        let t = self.expr(e)?;
        if t.ty == Type::Void {
            self.err("E0210", "這個運算式沒有回傳值，不能當成值使用", e.span);
            return None;
        }
        Some(t)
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
                    self.err("E0207", format!("未定義的變數 `{name}`"), e.span);
                    None
                }
            },
            ExprKind::Neg(inner) => {
                let inner_t = self.value(inner)?;
                if inner_t.ty != Type::Int {
                    self.err(
                        "E0211",
                        format!("負號 `-` 只能用於 int，但這裡是 {}", inner_t.ty),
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
                    let hint = if l.ty == Type::Str && r.ty == Type::Str && *op == BinOp::Add {
                        "（v0.0.1 尚不支援字串串接）"
                    } else {
                        ""
                    };
                    self.err(
                        "E0211",
                        format!(
                            "運算子 `{}` 不能用於 {} 與 {}{hint}",
                            op.symbol(),
                            l.ty,
                            r.ty
                        ),
                        e.span,
                    );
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
            ExprKind::Call {
                library,
                function,
                args,
            } => {
                let lib = library.name.as_str();
                if !stdlib::LIBRARIES.contains(&lib) {
                    self.err("E0201", format!("未知的函式庫 `{lib}`"), library.span);
                    return None;
                }
                if !self.is_loaded(lib) {
                    self.err(
                        "E0203",
                        format!("函式庫 `{lib}` 尚未載入，請加上 `--init using {lib}`"),
                        library.span,
                    );
                    return None;
                }
                let Some(sig) = stdlib::lookup(lib, &function.name) else {
                    let avail = stdlib::functions_of(lib).join("、");
                    self.err(
                        "E0204",
                        format!(
                            "函式庫 `{lib}` 沒有函式 `{}`（可用：{avail}）",
                            function.name
                        ),
                        function.span,
                    );
                    return None;
                };
                if args.len() != sig.params.len() {
                    self.err(
                        "E0205",
                        format!(
                            "`{lib}.{}` 需要 {} 個參數，但給了 {} 個",
                            function.name,
                            sig.params.len(),
                            args.len()
                        ),
                        e.span,
                    );
                    return None;
                }
                let mut targs = Vec::new();
                let mut ok = true;
                for (arg, param) in args.iter().zip(sig.params) {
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
                                format!("型別不符：預期 {want}，但得到 {}", t.ty),
                                arg.span,
                            );
                            ok = false;
                        }
                    }
                    targs.push(t);
                }
                ok.then_some(TExpr {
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
                        format!("變數 `{}` 已經宣告過", name.name),
                        name.span,
                    );
                    return None;
                }
                let declared = declared?;
                // 即使初始值有錯也登記變數，避免後續產生連帶錯誤。
                let id = self.locals.len();
                self.locals.push(Local {
                    name: name.name.clone(),
                    ty: declared,
                });
                self.scope.insert(name.name.clone(), id);
                let v = v?;
                if v.ty != declared {
                    self.err(
                        "E0206",
                        format!(
                            "型別不符：`{}` 宣告為 {declared}，但初始值是 {}",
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
                    self.err("E0207", format!("未定義的變數 `{}`", name.name), name.span);
                    return None;
                };
                let v = v?;
                let want = self.locals[id].ty;
                if v.ty != want {
                    self.err(
                        "E0206",
                        format!("型別不符：`{}` 是 {want}，不能指定為 {}", name.name, v.ty),
                        value.span,
                    );
                    return None;
                }
                Some(TStmt::Assign {
                    local: id,
                    value: v,
                })
            }
            Stmt::Expr(e) => {
                if !matches!(e.kind, ExprKind::Call { .. }) {
                    self.err(
                        "E0212",
                        "這個運算式沒有任何作用（陳述句必須是宣告、指定或函式呼叫）",
                        e.span,
                    );
                    return None;
                }
                self.expr(e).map(TStmt::Expr)
            }
        }
    }
}

/// 對整個程式做型別檢查。
pub fn check(program: &Program) -> Result<TypedProgram, Vec<Diagnostic>> {
    let mut c = Checker {
        loaded: Vec::new(),
        scope: HashMap::new(),
        locals: Vec::new(),
        errors: Vec::new(),
    };
    for init in &program.inits {
        let lib = &init.library;
        if !stdlib::LIBRARIES.contains(&lib.name.as_str()) {
            let avail = stdlib::LIBRARIES.join("、");
            c.err(
                "E0201",
                format!("未知的函式庫 `{}`（可用：{avail}）", lib.name),
                lib.span,
            );
        } else if c.is_loaded(&lib.name) {
            c.err("E0202", format!("函式庫 `{}` 重複載入", lib.name), lib.span);
        } else {
            c.loaded.push(lib.name.clone());
        }
    }
    let mut body = Vec::new();
    for s in &program.body {
        if let Some(t) = c.stmt(s) {
            body.push(t);
        }
    }
    if c.errors.is_empty() {
        Ok(TypedProgram {
            locals: c.locals,
            body,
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
}
