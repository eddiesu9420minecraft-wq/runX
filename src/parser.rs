//! 語法分析：Token → AST（遞迴下降）。
//!
//! 文法（v0.0.2）：
//! ```text
//! program   := NL* init* item*
//! init      := "--init" "using" IDENT NL+
//! item      := function | run | main
//! function  := IDENT ("(" params? ")")? ("->" IDENT)? "{" NL* stmt* "}" NL+
//! params    := IDENT IDENT ("," IDENT IDENT)*
//! run       := "--run" (IDENT | IDENT "(" args? ")") NL+
//! main      := "--main" NL stmt* "--end" NL+
//!            | "--run" NL stmt* "--end" NL+          （v0.0.1 舊語法，已淘汰）
//! stmt      := (IDENT IDENT "=" expr | IDENT "=" expr | "return" expr? | expr) NL
//! expr      := term (("+" | "-") term)*
//! term      := unary (("*" | "/") unary)*
//! unary     := "-" unary | primary
//! primary   := INT | STRING | IDENT | IDENT "(" args? ")"
//!            | IDENT "." IDENT "(" args? ")" | "(" expr ")"
//! ```

use crate::ast::*;
use crate::diagnostic::{Diagnostic, Span};
use crate::lexer::{Token, TokenKind};

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    errors: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
}

type PResult<T> = Result<T, Diagnostic>;

/// 區塊的結尾符號：`--end`（--main）或 `}`（函數）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closer {
    End,
    Brace,
}

impl Parser {
    fn peek(&self) -> &TokenKind {
        &self.tokens[self.pos].kind
    }

    fn peek_at(&self, n: usize) -> &TokenKind {
        let i = (self.pos + n).min(self.tokens.len() - 1);
        &self.tokens[i].kind
    }

    fn span(&self) -> Span {
        self.tokens[self.pos].span
    }

    fn bump(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn unexpected(&self, expected: &str) -> Diagnostic {
        Diagnostic::new(
            "E0101",
            format!("expected {expected}, found {}", self.peek().describe()),
            self.span(),
        )
    }

    fn expect(&mut self, kind: TokenKind, expected: &str) -> PResult<Token> {
        if *self.peek() == kind {
            Ok(self.bump())
        } else {
            Err(self.unexpected(expected))
        }
    }

    fn ident(&mut self, expected: &str) -> PResult<Ident> {
        match self.peek().clone() {
            TokenKind::Ident(name) => {
                let span = self.bump().span;
                Ok(Ident { name, span })
            }
            _ => Err(self.unexpected(expected)),
        }
    }

    fn skip_newlines(&mut self) {
        while *self.peek() == TokenKind::Newline {
            self.bump();
        }
    }

    /// 錯誤復原：跳到下一行開頭（或區塊結尾）。
    fn recover_line(&mut self) {
        while !matches!(
            self.peek(),
            TokenKind::Newline | TokenKind::Eof | TokenKind::End | TokenKind::RBrace
        ) {
            self.bump();
        }
    }

    /// 頂層錯誤復原：跳到下一個看起來像頂層項目的行。
    fn recover_item(&mut self) {
        loop {
            self.recover_line();
            match self.peek() {
                TokenKind::Eof => return,
                TokenKind::End | TokenKind::RBrace => {
                    self.bump();
                }
                _ => {
                    self.skip_newlines();
                    if matches!(
                        self.peek(),
                        TokenKind::Init | TokenKind::Run | TokenKind::Main | TokenKind::Eof
                    ) {
                        return;
                    }
                    // 函數宣告：IDENT 後面接 `(`、`->` 或 `{`
                    if matches!(self.peek(), TokenKind::Ident(_))
                        && matches!(
                            self.peek_at(1),
                            TokenKind::LParen | TokenKind::Arrow | TokenKind::LBrace
                        )
                        && self.looks_like_function()
                    {
                        return;
                    }
                    self.bump();
                }
            }
        }
    }

    /// 目前這一行是否以 `{` 結尾（用來分辨函數宣告與一般呼叫）。
    fn looks_like_function(&self) -> bool {
        let mut i = self.pos;
        while i < self.tokens.len() {
            match self.tokens[i].kind {
                TokenKind::LBrace => return true,
                TokenKind::Newline | TokenKind::Eof => return false,
                _ => i += 1,
            }
        }
        false
    }

    fn end_of_line(&mut self) -> PResult<()> {
        match self.peek() {
            TokenKind::Newline => {
                self.bump();
                Ok(())
            }
            TokenKind::Eof => Ok(()),
            _ => Err(self.unexpected("newline")),
        }
    }

    fn program(&mut self) -> Program {
        let mut program = Program {
            inits: Vec::new(),
            functions: Vec::new(),
            entry: Vec::new(),
            body: Vec::new(),
            warnings: Vec::new(),
        };
        let mut main_span: Option<Span> = None;
        let mut seen_item = false;

        loop {
            self.skip_newlines();
            let start = self.span();
            match self.peek().clone() {
                TokenKind::Eof => break,
                TokenKind::Init => {
                    if seen_item {
                        self.errors.push(Diagnostic::new(
                            "E0105",
                            "`--init` must come before all functions, `--run` and `--main`",
                            start,
                        ));
                    }
                    match self.init() {
                        Ok(i) => program.inits.push(i),
                        Err(e) => {
                            self.errors.push(e);
                            self.recover_item();
                        }
                    }
                }
                TokenKind::Main => {
                    seen_item = true;
                    self.bump();
                    self.main_block(&mut program, &mut main_span, start, false);
                }
                TokenKind::Run => {
                    seen_item = true;
                    self.bump();
                    if matches!(self.peek(), TokenKind::Newline | TokenKind::Eof) {
                        // v0.0.1 的多行 `--run` … `--end`
                        self.warnings.push(
                            Diagnostic::warning(
                                "W0001",
                                "the multi-line `--run` … `--end` block is deprecated",
                                start,
                            )
                            .with_help("use `--main` … `--end` instead"),
                        );
                        self.main_block(&mut program, &mut main_span, start, true);
                    } else {
                        match self.run_directive(start) {
                            Ok(r) => program.entry.push(EntryItem::Run(r)),
                            Err(e) => {
                                self.errors.push(e);
                                self.recover_item();
                            }
                        }
                    }
                }
                TokenKind::Ident(_) if self.looks_like_function() => {
                    seen_item = true;
                    match self.function() {
                        Ok(f) => program.functions.push(f),
                        Err(e) => {
                            self.errors.push(e);
                            self.recover_item();
                        }
                    }
                }
                TokenKind::End => {
                    self.errors.push(Diagnostic::new(
                        "E0101",
                        "unexpected `--end` without a matching `--main`",
                        start,
                    ));
                    self.bump();
                }
                _ => {
                    self.errors.push(
                        Diagnostic::new(
                            "E0104",
                            "statements must be inside a `--main` block or a function body",
                            start,
                        )
                        .with_help(
                            "only `--init`, `--run`, `--main` and function declarations are allowed at the top level",
                        ),
                    );
                    self.recover_item();
                }
            }
        }

        if program.entry.is_empty() && self.errors.is_empty() {
            self.errors.push(
                Diagnostic::new("E0102", "program has nothing to run", self.span())
                    .with_help("add a `--main` … `--end` block or a `--run <function>` directive"),
            );
        }
        program.warnings = std::mem::take(&mut self.warnings);
        program
    }

    /// 解析 `--main`（或舊版 `--run`）之後到 `--end` 的區塊。
    fn main_block(
        &mut self,
        program: &mut Program,
        main_span: &mut Option<Span>,
        start: Span,
        legacy: bool,
    ) {
        if let Some(first) = *main_span {
            self.errors.push(
                Diagnostic::new(
                    "E0106",
                    "a program can have at most one `--main` block",
                    start,
                )
                .with_help(format!(
                    "the first `--main` block is on line {}",
                    first.line
                )),
            );
        }
        if let Err(e) = self.end_of_line() {
            self.errors.push(e);
            self.recover_line();
        }
        let body = self.block(Closer::End, start, legacy);
        if main_span.is_none() {
            *main_span = Some(start);
            program.body = body;
            program.entry.push(EntryItem::Main(start));
        }
    }

    /// 解析陳述句直到 `--end` 或 `}`（會吃掉結尾符號）。
    fn block(&mut self, closer: Closer, start: Span, legacy: bool) -> Vec<Stmt> {
        let mut body = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                TokenKind::End if closer == Closer::End => {
                    self.bump();
                    return body;
                }
                TokenKind::RBrace if closer == Closer::Brace => {
                    self.bump();
                    return body;
                }
                TokenKind::Eof => {
                    let (code, msg) = match (closer, legacy) {
                        (Closer::End, true) => ("E0103", "unclosed `--run` block: missing `--end`"),
                        (Closer::End, false) => {
                            ("E0103", "unclosed `--main` block: missing `--end`")
                        }
                        (Closer::Brace, _) => ("E0109", "unclosed function body: missing `}`"),
                    };
                    self.errors.push(Diagnostic::new(code, msg, start));
                    return body;
                }
                TokenKind::Init => {
                    self.errors.push(Diagnostic::new(
                        "E0105",
                        "`--init` must come before all functions, `--run` and `--main`",
                        self.span(),
                    ));
                    self.bump();
                    self.recover_line();
                }
                TokenKind::Run | TokenKind::Main => {
                    self.errors.push(Diagnostic::new(
                        "E0101",
                        format!("{} is not allowed inside a block", self.peek().describe()),
                        self.span(),
                    ));
                    self.bump();
                    self.recover_line();
                }
                TokenKind::End | TokenKind::RBrace => {
                    self.errors.push(self.unexpected("a statement"));
                    self.bump();
                }
                _ => match self.stmt() {
                    Ok(s) => body.push(s),
                    Err(e) => {
                        self.errors.push(e);
                        self.recover_line();
                    }
                },
            }
        }
    }

    fn init(&mut self) -> PResult<InitDirective> {
        let start = self.bump().span; // --init
        self.expect(TokenKind::Using, "`using`")?;
        let library = self.ident("a library name")?;
        let span = start.to(library.span);
        self.end_of_line()?;
        Ok(InitDirective { library, span })
    }

    /// `--run <函數>`、`--run <函數>(<參數>)`、`--run shell(<指令>)`
    fn run_directive(&mut self, start: Span) -> PResult<RunDirective> {
        let target = self.expr()?;
        if !matches!(target.kind, ExprKind::Var(_) | ExprKind::FnCall { .. }) {
            return Err(Diagnostic::new(
                "E0108",
                "`--run` can only run a function or a shell command",
                target.span,
            )
            .with_help(
                "use `--run main`, `--run add(1, 2)` or `--run shell(\"…\")`; put other statements in a `--main` … `--end` block",
            ));
        }
        let span = start.to(target.span);
        self.end_of_line()?;
        Ok(RunDirective { target, span })
    }

    fn function(&mut self) -> PResult<FunctionDecl> {
        let name = self.ident("a function name")?;
        let mut params = Vec::new();
        if *self.peek() == TokenKind::LParen {
            self.bump();
            if *self.peek() != TokenKind::RParen {
                loop {
                    let ty = self.ident("a parameter type")?;
                    let pname = self.ident("a parameter name")?;
                    params.push(Param { ty, name: pname });
                    if *self.peek() == TokenKind::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
            }
            self.expect(TokenKind::RParen, "`)` or `,`")?;
        }
        let ret = if *self.peek() == TokenKind::Arrow {
            self.bump();
            Some(self.ident("a return type")?)
        } else {
            None
        };
        self.expect(TokenKind::LBrace, "`{`")?;
        let body = self.block(Closer::Brace, name.span, false);
        let span = name.span;
        if !matches!(self.peek(), TokenKind::Eof) {
            self.end_of_line()?;
        }
        Ok(FunctionDecl {
            name,
            params,
            ret,
            body,
            span,
        })
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let stmt = match (self.peek(), self.peek_at(1)) {
            (TokenKind::Return, _) => {
                let span = self.bump().span;
                let value = if matches!(
                    self.peek(),
                    TokenKind::Newline | TokenKind::Eof | TokenKind::RBrace | TokenKind::End
                ) {
                    None
                } else {
                    Some(self.expr()?)
                };
                Stmt::Return { value, span }
            }
            (TokenKind::Ident(_), TokenKind::Ident(_)) => {
                let ty = self.ident("a type")?;
                let name = self.ident("a variable name")?;
                self.expect(TokenKind::Assign, "`=`")?;
                let value = self.expr()?;
                Stmt::VarDecl { ty, name, value }
            }
            (TokenKind::Ident(_), TokenKind::Assign) => {
                let name = self.ident("a variable name")?;
                self.bump();
                let value = self.expr()?;
                Stmt::Assign { name, value }
            }
            _ => Stmt::Expr(self.expr()?),
        };
        if !matches!(self.peek(), TokenKind::End | TokenKind::RBrace) {
            self.end_of_line()?;
        }
        Ok(stmt)
    }

    fn expr(&mut self) -> PResult<Expr> {
        let mut lhs = self.term()?;
        loop {
            let op = match self.peek() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = self.term()?;
            lhs = binary(op, lhs, rhs);
        }
    }

    fn term(&mut self) -> PResult<Expr> {
        let mut lhs = self.unary()?;
        loop {
            let op = match self.peek() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = self.unary()?;
            lhs = binary(op, lhs, rhs);
        }
    }

    fn unary(&mut self) -> PResult<Expr> {
        if *self.peek() == TokenKind::Minus {
            let start = self.bump().span;
            let inner = self.unary()?;
            let span = start.to(inner.span);
            return Ok(Expr {
                kind: ExprKind::Neg(Box::new(inner)),
                span,
            });
        }
        self.primary()
    }

    fn args(&mut self) -> PResult<(Vec<Expr>, Token)> {
        self.expect(TokenKind::LParen, "`(`")?;
        let mut args = Vec::new();
        if *self.peek() != TokenKind::RParen {
            loop {
                args.push(self.expr()?);
                if *self.peek() == TokenKind::Comma {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        let close = self.expect(TokenKind::RParen, "`)` or `,`")?;
        Ok((args, close))
    }

    fn primary(&mut self) -> PResult<Expr> {
        let span = self.span();
        match self.peek().clone() {
            TokenKind::Int(v) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Int(v),
                    span,
                })
            }
            TokenKind::Str(s) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Str(s),
                    span,
                })
            }
            TokenKind::Ident(name) => {
                self.bump();
                match self.peek() {
                    TokenKind::Dot => {
                        self.bump();
                        let library = Ident { name, span };
                        let function = self.ident("a function name")?;
                        let (args, close) = self.args()?;
                        Ok(Expr {
                            kind: ExprKind::Call {
                                library,
                                function,
                                args,
                            },
                            span: span.to(close.span),
                        })
                    }
                    TokenKind::LParen => {
                        let function = Ident { name, span };
                        let (args, close) = self.args()?;
                        Ok(Expr {
                            kind: ExprKind::FnCall { function, args },
                            span: span.to(close.span),
                        })
                    }
                    _ => Ok(Expr {
                        kind: ExprKind::Var(name),
                        span,
                    }),
                }
            }
            TokenKind::LParen => {
                self.bump();
                let inner = self.expr()?;
                let close = self.expect(TokenKind::RParen, "`)`")?;
                Ok(Expr {
                    kind: inner.kind,
                    span: span.to(close.span),
                })
            }
            _ => Err(self.unexpected("an expression")),
        }
    }
}

fn binary(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    let span = lhs.span.to(rhs.span);
    Expr {
        kind: ExprKind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        span,
    }
}

/// 解析 Token 序列；有錯誤時回傳全部錯誤（警告保存在 `Program::warnings`）。
pub fn parse(tokens: Vec<Token>) -> Result<Program, Vec<Diagnostic>> {
    let mut p = Parser {
        tokens,
        pos: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    let program = p.program();
    if p.errors.is_empty() {
        Ok(program)
    } else {
        Err(p.errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    fn parse_src(src: &str) -> Result<Program, Vec<Diagnostic>> {
        parse(lex(src).unwrap())
    }

    fn body_expr(src: &str) -> ExprKind {
        let p = parse_src(&format!("--run\n{src}\n--end\n")).unwrap();
        match &p.body[0] {
            Stmt::Expr(e) => e.kind.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn hello_world() {
        let p = parse_src(
            "--init using string\n--init using io\n\n--run\n    string message = \"Hello, runX!\"\n    io.print(message)\n--end\n",
        )
        .unwrap();
        assert_eq!(p.inits.len(), 2);
        assert_eq!(p.inits[1].library.name, "io");
        assert!(
            matches!(&p.body[0], Stmt::VarDecl { ty, name, .. } if ty.name == "string" && name.name == "message")
        );
        assert!(
            matches!(&p.body[1], Stmt::Expr(Expr { kind: ExprKind::Call { args, .. }, .. }) if args.len() == 1)
        );
    }

    #[test]
    fn precedence() {
        // 1 + 2 * 3 => Add(1, Mul(2, 3))
        match body_expr("1 + 2 * 3") {
            ExprKind::Binary {
                op: BinOp::Add,
                rhs,
                ..
            } => {
                assert!(matches!(rhs.kind, ExprKind::Binary { op: BinOp::Mul, .. }))
            }
            other => panic!("{other:?}"),
        }
        // (1 + 2) * 3 => Mul(Add, 3)
        assert!(matches!(
            body_expr("(1 + 2) * 3"),
            ExprKind::Binary { op: BinOp::Mul, .. }
        ));
        // 左結合：8 - 2 - 1 => Sub(Sub(8,2),1)
        match body_expr("8 - 2 - 1") {
            ExprKind::Binary {
                op: BinOp::Sub,
                lhs,
                ..
            } => {
                assert!(matches!(lhs.kind, ExprKind::Binary { op: BinOp::Sub, .. }))
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(body_expr("-(2)"), ExprKind::Neg(_)));
    }

    #[test]
    fn assignment() {
        let p = parse_src("--run\nint a = 1\na = a + 1\n--end").unwrap();
        assert!(matches!(&p.body[1], Stmt::Assign { name, .. } if name.name == "a"));
    }

    #[test]
    fn missing_end_and_run() {
        let e = parse_src("--run\nio.print(1)\n").unwrap_err();
        assert_eq!(e[0].code, "E0103");
        let e = parse_src("--init using io\n").unwrap_err();
        assert_eq!(e[0].code, "E0102");
    }

    #[test]
    fn init_after_run() {
        let e = parse_src("--run\n--init using io\n--end").unwrap_err();
        assert_eq!(e[0].code, "E0105");
    }

    #[test]
    fn code_after_end() {
        let e = parse_src("--run\n--end\nio.print(1)").unwrap_err();
        assert_eq!(e[0].code, "E0104");
    }

    #[test]
    fn reports_multiple_errors_with_positions() {
        let e = parse_src("--run\n  int a = \n  io.print(1 +)\n--end").unwrap_err();
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].span.line, e[0].span.col), (2, 11));
        assert_eq!((e[1].span.line, e[1].span.col), (3, 15));
    }

    // ───────────── v0.0.2 ─────────────

    #[test]
    fn functions_and_run_forms() {
        let p = parse_src(
            "--init using io\n\nmain {\n    io.print(6)\n}\n\nadd(int a, int b) -> int {\n    return a + b\n}\n\nshow() {\n}\n\n--run main\n--run add(1, 2)\n--run shell(\"echo 5\")\n--main\n    io.print(add(1, 2))\n--end\n",
        )
        .unwrap();
        assert_eq!(p.functions.len(), 3);
        let add = &p.functions[1];
        assert_eq!(add.name.name, "add");
        assert_eq!(add.params.len(), 2);
        assert_eq!(add.params[1].name.name, "b");
        assert_eq!(add.ret.as_ref().unwrap().name, "int");
        assert!(matches!(&add.body[0], Stmt::Return { value: Some(_), .. }));
        assert!(p.functions[0].params.is_empty() && p.functions[0].ret.is_none());
        assert!(p.functions[2].body.is_empty());
        assert_eq!(p.entry.len(), 4);
        assert!(
            matches!(&p.entry[0], EntryItem::Run(r) if matches!(&r.target.kind, ExprKind::Var(n) if n == "main"))
        );
        assert!(
            matches!(&p.entry[2], EntryItem::Run(r) if matches!(&r.target.kind, ExprKind::FnCall { function, .. } if function.name == "shell"))
        );
        assert!(matches!(p.entry[3], EntryItem::Main(_)));
        assert!(p.warnings.is_empty());
        assert!(
            matches!(&p.body[0], Stmt::Expr(Expr { kind: ExprKind::Call { args, .. }, .. })
            if matches!(args[0].kind, ExprKind::FnCall { .. }))
        );
    }

    #[test]
    fn legacy_run_block_warns() {
        let p = parse_src("--run\n--end\n").unwrap();
        assert_eq!(p.warnings.len(), 1);
        assert_eq!(p.warnings[0].code, "W0001");
        assert!(!p.warnings[0].is_error());
        assert!(matches!(p.entry[0], EntryItem::Main(_)));
    }

    #[test]
    fn only_run_directives_without_main() {
        let p = parse_src("main {\n}\n--run main\n").unwrap();
        assert!(p.body.is_empty());
        assert_eq!(p.entry.len(), 1);
    }

    #[test]
    fn at_most_one_main_block() {
        let e = parse_src("--main\n--end\n--main\n--end\n").unwrap_err();
        assert_eq!((e[0].code, e[0].span.line), ("E0106", 3));
        let e = parse_src("--run\n--end\n--main\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0106");
    }

    #[test]
    fn run_directive_must_be_function() {
        let e = parse_src("--init using io\n--run io.print(1)\n").unwrap_err();
        assert_eq!((e[0].code, e[0].span.col), ("E0108", 7));
        let e = parse_src("--run 1 + 2\n").unwrap_err();
        assert_eq!(e[0].code, "E0108");
    }

    #[test]
    fn function_errors() {
        let e = parse_src("f(int a {\n}\n--run f(1)\n").unwrap_err();
        assert_eq!(e[0].code, "E0101");
        let e = parse_src("--run f\nf {\n  return 1\n").unwrap_err();
        assert_eq!(e[0].code, "E0109");
        let e = parse_src("--main\n  return\n--end\n--init using io\n").unwrap_err();
        assert_eq!((e[0].code, e[0].span.line), ("E0105", 4));
        let e = parse_src("--main\n--end\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0101");
    }

    #[test]
    fn missing_main_end() {
        let e = parse_src("--main\nio.print(1)\n").unwrap_err();
        assert_eq!(e[0].code, "E0103");
        assert!(e[0].message.contains("--main"));
    }
}
