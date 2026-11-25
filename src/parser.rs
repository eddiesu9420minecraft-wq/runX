//! 語法分析：Token → AST（遞迴下降）。
//!
//! 文法（v0.0.1）：
//! ```text
//! program   := NL* init* NL* "--run" NL stmt* "--end" NL* EOF
//! init      := "--init" "using" IDENT NL+
//! stmt      := (IDENT IDENT "=" expr | IDENT "=" expr | expr) NL
//! expr      := term (("+" | "-") term)*
//! term      := unary (("*" | "/") unary)*
//! unary     := "-" unary | primary
//! primary   := INT | STRING | IDENT | IDENT "." IDENT "(" args? ")" | "(" expr ")"
//! ```

use crate::ast::*;
use crate::diagnostic::{Diagnostic, Span};
use crate::lexer::{Token, TokenKind};

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    errors: Vec<Diagnostic>,
}

type PResult<T> = Result<T, Diagnostic>;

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
            format!("預期 {expected}，但遇到 {}", self.peek().describe()),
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

    /// 錯誤復原：跳到下一行開頭。
    fn recover_line(&mut self) {
        while !matches!(
            self.peek(),
            TokenKind::Newline | TokenKind::Eof | TokenKind::End
        ) {
            self.bump();
        }
    }

    fn end_of_line(&mut self) -> PResult<()> {
        match self.peek() {
            TokenKind::Newline => {
                self.bump();
                Ok(())
            }
            TokenKind::Eof => Ok(()),
            _ => Err(self.unexpected("換行")),
        }
    }

    fn program(&mut self) -> Program {
        let mut inits = Vec::new();
        self.skip_newlines();
        while *self.peek() == TokenKind::Init {
            match self.init() {
                Ok(i) => inits.push(i),
                Err(e) => {
                    self.errors.push(e);
                    self.recover_line();
                }
            }
            self.skip_newlines();
        }

        let mut body = Vec::new();
        if *self.peek() != TokenKind::Run {
            let msg = if *self.peek() == TokenKind::Eof {
                "缺少 `--run` 程式區塊".to_string()
            } else {
                format!(
                    "預期 `--init` 或 `--run`，但遇到 {}",
                    self.peek().describe()
                )
            };
            self.errors.push(Diagnostic::new("E0102", msg, self.span()));
            return Program { inits, body };
        }
        let run_span = self.bump().span;
        if let Err(e) = self.end_of_line() {
            self.errors.push(e);
            self.recover_line();
        }

        loop {
            self.skip_newlines();
            match self.peek() {
                TokenKind::End => {
                    self.bump();
                    break;
                }
                TokenKind::Eof => {
                    self.errors.push(Diagnostic::new(
                        "E0103",
                        "`--run` 區塊缺少結尾的 `--end`",
                        run_span,
                    ));
                    return Program { inits, body };
                }
                TokenKind::Init => {
                    self.errors.push(Diagnostic::new(
                        "E0105",
                        "`--init` 必須寫在 `--run` 之前",
                        self.span(),
                    ));
                    self.bump();
                    self.recover_line();
                }
                TokenKind::Run => {
                    self.errors.push(Diagnostic::new(
                        "E0101",
                        "`--run` 區塊不能巢狀",
                        self.span(),
                    ));
                    self.bump();
                    self.recover_line();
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

        self.skip_newlines();
        if *self.peek() != TokenKind::Eof {
            self.errors.push(Diagnostic::new(
                "E0104",
                "`--end` 之後不能再有程式碼",
                self.span(),
            ));
        }
        Program { inits, body }
    }

    fn init(&mut self) -> PResult<InitDirective> {
        let start = self.bump().span; // --init
        self.expect(TokenKind::Using, "`using`")?;
        let library = self.ident("函式庫名稱")?;
        let span = start.to(library.span);
        self.end_of_line()?;
        Ok(InitDirective { library, span })
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let stmt = match (self.peek(), self.peek_at(1)) {
            (TokenKind::Ident(_), TokenKind::Ident(_)) => {
                let ty = self.ident("型別")?;
                let name = self.ident("變數名稱")?;
                self.expect(TokenKind::Assign, "`=`")?;
                let value = self.expr()?;
                Stmt::VarDecl { ty, name, value }
            }
            (TokenKind::Ident(_), TokenKind::Assign) => {
                let name = self.ident("變數名稱")?;
                self.bump();
                let value = self.expr()?;
                Stmt::Assign { name, value }
            }
            _ => Stmt::Expr(self.expr()?),
        };
        if *self.peek() != TokenKind::End {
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
                if *self.peek() != TokenKind::Dot {
                    return Ok(Expr {
                        kind: ExprKind::Var(name),
                        span,
                    });
                }
                self.bump();
                let library = Ident { name, span };
                let function = self.ident("函式名稱")?;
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
                let close = self.expect(TokenKind::RParen, "`)` 或 `,`")?;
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
                self.bump();
                let inner = self.expr()?;
                let close = self.expect(TokenKind::RParen, "`)`")?;
                Ok(Expr {
                    kind: inner.kind,
                    span: span.to(close.span),
                })
            }
            _ => Err(self.unexpected("運算式")),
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

/// 解析 Token 序列；有錯誤時回傳全部錯誤。
pub fn parse(tokens: Vec<Token>) -> Result<Program, Vec<Diagnostic>> {
    let mut p = Parser {
        tokens,
        pos: 0,
        errors: Vec::new(),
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
}
