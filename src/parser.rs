//! 語法分析：Token → AST（遞迴下降）。
//!
//! 文法（v0.0.3）：
//! ```text
//! program   := NL* init* item*
//! init      := "--init" "using" IDENT NL+
//! item      := function | global | run | main
//! global    := IDENT IDENT "=" expr NL+
//! function  := IDENT ("(" params? ")")? ("->" IDENT)? block NL+
//! params    := IDENT IDENT ("," IDENT IDENT)*
//! run       := "--run" (IDENT | IDENT "(" args? ")") NL+
//! main      := "--main" NL stmt* "--end" NL+
//!            | "--run" NL stmt* "--end" NL+          （v0.0.1 舊語法，已淘汰）
//! block     := "{" NL* stmt* "}"
//! stmt      := ( IDENT IDENT "=" expr
//!              | IDENT ("=" | "+=" | "-=" | "*=" | "/=" | "%=") expr
//!              | "return" expr? | "break" | "continue"
//!              | "if" expr block ("else" "if" expr block)* ("else" block)?
//!              | "while" expr block
//!              | "for" IDENT "in" expr (".." | "..=") expr block
//!              | expr ) NL
//! expr      := and ("||" and)*
//! and       := cmp ("&&" cmp)*
//! cmp       := sum (("==" | "!=" | "<" | "<=" | ">" | ">=") sum)?   （不可連鎖）
//! sum       := term (("+" | "-") term)*
//! term      := unary (("*" | "/" | "%") unary)*
//! unary     := ("-" | "!") unary | primary
//! primary   := INT | STRING | "true" | "false" | IDENT | IDENT "(" args? ")"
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
    /// Current nesting of expressions and blocks (see [`MAX_NESTING`]).
    depth: usize,
}

/// Deepest nesting of parentheses, unary operators and `{ }` blocks a program may
/// use, and the most operators in one chain (`a + b + …`). Beyond these the
/// compiler reports E0112 instead of exhausting its stack.
const MAX_NESTING: usize = 256;
const MAX_CHAIN: usize = 10_000;

type PResult<T> = Result<T, Diagnostic>;

/// 區塊的結尾符號：`--end`（--main）或 `}`（函數、if / while / for 區塊）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closer {
    End,
    /// function body
    Brace,
    /// `if` / `else` / `while` / `for` body
    Block,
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
                    if self.looks_like_global()
                        || matches!(
                            self.peek(),
                            TokenKind::Const | TokenKind::Extern | TokenKind::Struct
                        )
                    {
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

    /// `<type> <name> =` (or `<type>[] <name> =`) at the top level declares a global.
    fn looks_like_global(&self) -> bool {
        matches!(self.peek(), TokenKind::Ident(_))
            && ((matches!(self.peek_at(1), TokenKind::Ident(_))
                && matches!(self.peek_at(2), TokenKind::Assign))
                || (matches!(self.peek_at(1), TokenKind::LBracket)
                    && matches!(self.peek_at(2), TokenKind::RBracket)
                    && matches!(self.peek_at(3), TokenKind::Ident(_))
                    && matches!(self.peek_at(4), TokenKind::Assign)))
    }

    /// A type name: `int`, or an array type `int[]`.
    fn type_name(&mut self, expected: &str) -> PResult<Ident> {
        let mut t = self.ident(expected)?;
        if *self.peek() == TokenKind::LBracket && *self.peek_at(1) == TokenKind::RBracket {
            self.bump();
            let close = self.bump().span;
            t.name.push_str("[]");
            t.span = t.span.to(close);
        }
        Ok(t)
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
            globals: Vec::new(),
            externs: Vec::new(),
            structs: Vec::new(),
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
                TokenKind::Struct => {
                    seen_item = true;
                    match self.struct_decl() {
                        Ok(d) => program.structs.push(d),
                        Err(e) => {
                            self.errors.push(e);
                            self.recover_item();
                        }
                    }
                }
                TokenKind::Extern => {
                    seen_item = true;
                    match self.extern_decl() {
                        Ok(e) => program.externs.push(e),
                        Err(e) => {
                            self.errors.push(e);
                            self.recover_item();
                        }
                    }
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
                TokenKind::Const | TokenKind::Ident(_)
                    if *self.peek() == TokenKind::Const || self.looks_like_global() =>
                {
                    seen_item = true;
                    match self.global() {
                        Ok(g) => program.globals.push(g),
                        Err(e) => {
                            self.errors.push(e);
                            self.recover_item();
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
                            "only `--init`, `--run`, `--main`, functions and global variables (`int x = 0`) are allowed at the top level",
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
        self.depth += 1;
        let body = if self.depth > MAX_NESTING {
            let e = self.too_deep();
            self.errors.push(e);
            // Skip to the end of the input: nothing inside can be trusted.
            while *self.peek() != TokenKind::Eof {
                self.bump();
            }
            Vec::new()
        } else {
            self.block_inner(closer, start, legacy)
        };
        self.depth -= 1;
        body
    }

    fn block_inner(&mut self, closer: Closer, start: Span, legacy: bool) -> Vec<Stmt> {
        let mut body = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                TokenKind::End if closer == Closer::End => {
                    self.bump();
                    return body;
                }
                TokenKind::RBrace if closer != Closer::End => {
                    self.bump();
                    return body;
                }
                TokenKind::End => {
                    // A `{` block left open inside `--main`: report it and let the
                    // enclosing `--main` block consume the `--end`.
                    self.errors.push(
                        Diagnostic::new("E0109", "unclosed block: missing `}`", start)
                            .with_help("add `}` to close the block before `--end`"),
                    );
                    return body;
                }
                TokenKind::Eof => {
                    let (code, msg) = match (closer, legacy) {
                        (Closer::End, true) => ("E0103", "unclosed `--run` block: missing `--end`"),
                        (Closer::End, false) => {
                            ("E0103", "unclosed `--main` block: missing `--end`")
                        }
                        (Closer::Brace, _) => ("E0109", "unclosed function body: missing `}`"),
                        (Closer::Block, _) => ("E0109", "unclosed block: missing `}`"),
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
                TokenKind::RBrace => {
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
        if let TokenKind::Str(path) = self.peek().clone() {
            // `--init using "util.rux"`: a module, named after the file.
            let pspan = self.bump().span;
            let stem = std::path::Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let span = start.to(pspan);
            self.end_of_line()?;
            return Ok(InitDirective {
                library: Ident {
                    name: stem,
                    span: pspan,
                },
                path: Some(path),
                span,
            });
        }
        let library = self.ident("a library name or a module file (\"util.rux\")")?;
        let span = start.to(library.span);
        self.end_of_line()?;
        Ok(InitDirective {
            library,
            path: None,
            span,
        })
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

    /// `<type> <name> = <expr>` (or `const <type> <name> = <expr>`) at the top level.
    fn global(&mut self) -> PResult<GlobalDecl> {
        let constant = *self.peek() == TokenKind::Const;
        if constant {
            self.bump();
        }
        let ty = self.type_name("a type")?;
        let name = self.ident("a variable name")?;
        self.expect(TokenKind::Assign, "`=`")?;
        let value = self.expr()?;
        self.end_of_line()?;
        Ok(GlobalDecl {
            ty,
            name,
            value,
            constant,
        })
    }

    /// `struct <Name> {` NL (`<type> <field>` NL)* `}`
    fn struct_decl(&mut self) -> PResult<StructDecl> {
        self.bump(); // struct
        let name = self.ident("a struct name")?;
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                TokenKind::RBrace => {
                    self.bump();
                    break;
                }
                TokenKind::Eof => {
                    return Err(Diagnostic::new(
                        "E0109",
                        "unclosed struct: missing `}`",
                        name.span,
                    ));
                }
                _ => {
                    let ty = self.type_name("a field type")?;
                    let fname = self.ident("a field name")?;
                    fields.push(Param { ty, name: fname });
                    if !matches!(self.peek(), TokenKind::RBrace) {
                        self.end_of_line()?;
                    }
                }
            }
        }
        if !matches!(self.peek(), TokenKind::Eof) {
            self.end_of_line()?;
        }
        Ok(StructDecl { name, fields })
    }

    /// `extern "<library>" <name>(<params>) -> <type>`
    fn extern_decl(&mut self) -> PResult<ExternDecl> {
        self.bump(); // extern
        let (library, library_span) = match self.peek().clone() {
            TokenKind::Str(s) => (s, self.bump().span),
            _ => {
                return Err(self.unexpected("a library or object file name in quotes").with_help(
                    "e.g. `extern \"kernel32\" GetTickCount64() -> int` or `extern \"native/add.o\" add(int a, int b) -> int`",
                ));
            }
        };
        let name = self.ident("a C function name")?;
        self.expect(TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        if *self.peek() != TokenKind::RParen {
            loop {
                let ty = self.type_name("a parameter type")?;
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
        let ret = if *self.peek() == TokenKind::Arrow {
            self.bump();
            Some(self.type_name("a return type")?)
        } else {
            None
        };
        self.end_of_line()?;
        Ok(ExternDecl {
            library,
            library_span,
            name,
            params,
            ret,
        })
    }

    fn function(&mut self) -> PResult<FunctionDecl> {
        let name = self.ident("a function name")?;
        let mut params = Vec::new();
        if *self.peek() == TokenKind::LParen {
            self.bump();
            if *self.peek() != TokenKind::RParen {
                loop {
                    let ty = self.type_name("a parameter type")?;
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
            Some(self.type_name("a return type")?)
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

    /// `{ … }` after `if`, `else`, `while` or `for`.
    fn brace_block(&mut self, keyword: &str, start: Span) -> PResult<Vec<Stmt>> {
        if *self.peek() != TokenKind::LBrace {
            return Err(self.unexpected("`{`").with_help(format!(
                "the body of `{keyword}` must be a block in braces, e.g. `{keyword} … {{ … }}`"
            )));
        }
        self.bump();
        Ok(self.block(Closer::Block, start, false))
    }

    /// Whether an `else` follows (possibly on the next line).
    fn else_follows(&mut self) -> bool {
        let mut i = self.pos;
        while self.tokens[i].kind == TokenKind::Newline {
            i += 1;
        }
        if self.tokens[i].kind == TokenKind::Else {
            self.pos = i;
            true
        } else {
            false
        }
    }

    fn if_stmt(&mut self) -> PResult<Stmt> {
        let span = self.bump().span; // if
        let cond = self.expr()?;
        let then_body = self.brace_block("if", span)?;
        let else_body = if self.else_follows() {
            let else_span = self.bump().span;
            if *self.peek() == TokenKind::If {
                Some(vec![self.if_stmt()?])
            } else {
                Some(self.brace_block("else", else_span)?)
            }
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_body,
            else_body,
            span,
        })
    }

    fn for_stmt(&mut self) -> PResult<Stmt> {
        let span = self.bump().span; // for
        let var = self.ident("a loop variable name")?;
        self.expect(TokenKind::In, "`in`")?;
        let start = self.expr()?;
        let inclusive = match self.peek() {
            TokenKind::DotDot => false,
            TokenKind::DotDotEq => true,
            _ => {
                return Err(self.unexpected("`..` or `..=`").with_help(
                    "`for` loops over an integer range: `for i in 0..10` (end excluded) or `for i in 1..=10` (end included)",
                ));
            }
        };
        self.bump();
        let end = self.expr()?;
        let body = self.brace_block("for", span)?;
        Ok(Stmt::For {
            var,
            start,
            end,
            inclusive,
            body,
            span,
        })
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let compound = |k: &TokenKind| match k {
            TokenKind::PlusAssign => Some(BinOp::Add),
            TokenKind::MinusAssign => Some(BinOp::Sub),
            TokenKind::StarAssign => Some(BinOp::Mul),
            TokenKind::SlashAssign => Some(BinOp::Div),
            TokenKind::PercentAssign => Some(BinOp::Rem),
            _ => None,
        };
        let stmt = match (self.peek(), self.peek_at(1)) {
            (TokenKind::If, _) => self.if_stmt()?,
            (TokenKind::While, _) => {
                let span = self.bump().span;
                let cond = self.expr()?;
                let body = self.brace_block("while", span)?;
                Stmt::While { cond, body, span }
            }
            (TokenKind::For, _) => self.for_stmt()?,
            (TokenKind::Break, _) => Stmt::Break(self.bump().span),
            (TokenKind::Continue, _) => Stmt::Continue(self.bump().span),
            (TokenKind::Else, _) => {
                return Err(Diagnostic::new(
                    "E0111",
                    "`else` without a matching `if`",
                    self.span(),
                )
                .with_help("`else` must directly follow the `}` of an `if` block"));
            }
            (TokenKind::Ident(_), k) if compound(k).is_some() => {
                let op = compound(k);
                let name = self.ident("a variable name")?;
                self.bump();
                let value = self.expr()?;
                Stmt::Assign { name, op, value }
            }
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
            (TokenKind::Const, _) => {
                self.bump();
                let ty = self.type_name("a type")?;
                let name = self.ident("a constant name")?;
                self.expect(TokenKind::Assign, "`=`")?;
                let value = self.expr()?;
                Stmt::VarDecl {
                    ty,
                    name,
                    value,
                    constant: true,
                }
            }
            (TokenKind::Ident(_), TokenKind::LBracket)
                if *self.peek_at(2) == TokenKind::RBracket =>
            {
                let ty = self.type_name("a type")?;
                let name = self.ident("a variable name")?;
                self.expect(TokenKind::Assign, "`=`")?;
                let value = self.expr()?;
                Stmt::VarDecl {
                    ty,
                    name,
                    value,
                    constant: false,
                }
            }
            (TokenKind::Ident(_), TokenKind::Ident(_)) => {
                let ty = self.type_name("a type")?;
                let name = self.ident("a variable name")?;
                self.expect(TokenKind::Assign, "`=`")?;
                let value = self.expr()?;
                Stmt::VarDecl {
                    ty,
                    name,
                    value,
                    constant: false,
                }
            }
            (TokenKind::Ident(_), TokenKind::Assign) => {
                let name = self.ident("a variable name")?;
                self.bump();
                let value = self.expr()?;
                Stmt::Assign {
                    name,
                    op: None,
                    value,
                }
            }
            _ => {
                let e = self.expr()?;
                // `xs[i] = v` / `xs[i] += v`
                let op = match self.peek() {
                    TokenKind::Assign => Some(None),
                    k => compound(k).map(Some),
                };
                match (e.kind, op) {
                    (ExprKind::Member { base, member }, Some(op)) => {
                        self.bump();
                        let value = self.expr()?;
                        Stmt::FieldAssign {
                            object: Expr {
                                span: base.span,
                                kind: ExprKind::Var(base.name),
                            },
                            field: member,
                            op,
                            value,
                        }
                    }
                    (ExprKind::Field { base, field }, Some(op)) => {
                        self.bump();
                        let value = self.expr()?;
                        Stmt::FieldAssign {
                            object: *base,
                            field,
                            op,
                            value,
                        }
                    }
                    (ExprKind::Index { base, index }, Some(op)) => {
                        let ExprKind::Var(name) = base.kind else {
                            return Err(Diagnostic::new(
                                "E0101",
                                "only an array variable can be assigned by index (`xs[i] = v`)",
                                base.span,
                            ));
                        };
                        self.bump();
                        let value = self.expr()?;
                        Stmt::IndexAssign {
                            target: Ident {
                                name,
                                span: base.span,
                            },
                            index: *index,
                            op,
                            value,
                        }
                    }
                    (kind, _) => Stmt::Expr(Expr { kind, span: e.span }),
                }
            }
        };
        if !matches!(self.peek(), TokenKind::End | TokenKind::RBrace) {
            self.end_of_line()?;
        }
        Ok(stmt)
    }

    fn too_deep(&self) -> Diagnostic {
        Diagnostic::new(
            "E0112",
            format!("nesting is too deep (more than {MAX_NESTING} levels)"),
            self.span(),
        )
        .with_help("split the expression or block into functions or variables")
    }

    fn chain_too_long(&self) -> Diagnostic {
        Diagnostic::new(
            "E0112",
            format!("expression is too long (more than {MAX_CHAIN} operators in a row)"),
            self.span(),
        )
        .with_help("split it into several statements")
    }

    fn expr(&mut self) -> PResult<Expr> {
        self.depth += 1;
        let r = if self.depth > MAX_NESTING {
            Err(self.too_deep())
        } else {
            self.or_expr()
        };
        self.depth -= 1;
        r
    }

    fn or_expr(&mut self) -> PResult<Expr> {
        let mut n = 0;
        let mut lhs = self.and()?;
        while *self.peek() == TokenKind::OrOr {
            n += 1;
            if n > MAX_CHAIN {
                return Err(self.chain_too_long());
            }
            self.bump();
            let rhs = self.and()?;
            lhs = binary(BinOp::Or, lhs, rhs);
        }
        Ok(lhs)
    }

    fn and(&mut self) -> PResult<Expr> {
        let mut n = 0;
        let mut lhs = self.comparison()?;
        while *self.peek() == TokenKind::AndAnd {
            n += 1;
            if n > MAX_CHAIN {
                return Err(self.chain_too_long());
            }
            self.bump();
            let rhs = self.comparison()?;
            lhs = binary(BinOp::And, lhs, rhs);
        }
        Ok(lhs)
    }

    fn comparison_op(&self) -> Option<BinOp> {
        Some(match self.peek() {
            TokenKind::EqEq => BinOp::Eq,
            TokenKind::NotEq => BinOp::Ne,
            TokenKind::Lt => BinOp::Lt,
            TokenKind::Le => BinOp::Le,
            TokenKind::Gt => BinOp::Gt,
            TokenKind::Ge => BinOp::Ge,
            _ => return None,
        })
    }

    fn comparison(&mut self) -> PResult<Expr> {
        let lhs = self.sum()?;
        let Some(op) = self.comparison_op() else {
            return Ok(lhs);
        };
        self.bump();
        let rhs = self.sum()?;
        if self.comparison_op().is_some() {
            return Err(Diagnostic::new(
                "E0110",
                "comparison operators cannot be chained",
                self.span(),
            )
            .with_help("split the comparison with `&&`, e.g. `a < b && b < c`"));
        }
        Ok(binary(op, lhs, rhs))
    }

    fn sum(&mut self) -> PResult<Expr> {
        let mut n = 0;
        let mut lhs = self.term()?;
        loop {
            let op = match self.peek() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => return Ok(lhs),
            };
            n += 1;
            if n > MAX_CHAIN {
                return Err(self.chain_too_long());
            }
            self.bump();
            let rhs = self.term()?;
            lhs = binary(op, lhs, rhs);
        }
    }

    fn term(&mut self) -> PResult<Expr> {
        let mut n = 0;
        let mut lhs = self.unary()?;
        loop {
            let op = match self.peek() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                _ => return Ok(lhs),
            };
            n += 1;
            if n > MAX_CHAIN {
                return Err(self.chain_too_long());
            }
            self.bump();
            let rhs = self.unary()?;
            lhs = binary(op, lhs, rhs);
        }
    }

    fn unary(&mut self) -> PResult<Expr> {
        let neg = match self.peek() {
            TokenKind::Minus => true,
            TokenKind::Not => false,
            _ => return self.primary(),
        };
        let start = self.bump().span;
        self.depth += 1;
        let inner = if self.depth > MAX_NESTING {
            Err(self.too_deep())
        } else {
            self.unary()
        };
        self.depth -= 1;
        let inner = Box::new(inner?);
        let span = start.to(inner.span);
        let kind = if neg {
            ExprKind::Neg(inner)
        } else {
            ExprKind::Not(inner)
        };
        Ok(Expr { kind, span })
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

    /// A primary expression followed by any number of `[index]`.
    fn primary(&mut self) -> PResult<Expr> {
        let mut e = self.primary_base()?;
        loop {
            match self.peek() {
                TokenKind::LBracket => {
                    self.bump();
                    let index = self.expr()?;
                    let close = self.expect(TokenKind::RBracket, "`]`")?;
                    let span = e.span.to(close.span);
                    e = Expr {
                        kind: ExprKind::Index {
                            base: Box::new(e),
                            index: Box::new(index),
                        },
                        span,
                    };
                }
                TokenKind::Dot => {
                    self.bump();
                    let field = self.ident("a field name")?;
                    let span = e.span.to(field.span);
                    e = Expr {
                        kind: ExprKind::Field {
                            base: Box::new(e),
                            field,
                        },
                        span,
                    };
                }
                _ => return Ok(e),
            }
        }
    }

    fn primary_base(&mut self) -> PResult<Expr> {
        let span = self.span();
        if *self.peek() == TokenKind::LBracket {
            // `[a, b, c]`
            self.bump();
            let mut items = Vec::new();
            if *self.peek() != TokenKind::RBracket {
                loop {
                    items.push(self.expr()?);
                    if *self.peek() == TokenKind::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
            }
            let close = self.expect(TokenKind::RBracket, "`]` or `,`")?;
            return Ok(Expr {
                kind: ExprKind::ArrayLit(items),
                span: span.to(close.span),
            });
        }
        match self.peek().clone() {
            TokenKind::Int(v) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Int(v),
                    span,
                })
            }
            TokenKind::True | TokenKind::False => {
                let value = *self.peek() == TokenKind::True;
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Bool(value),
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
                        if *self.peek() != TokenKind::LParen {
                            let end = function.span;
                            return Ok(Expr {
                                kind: ExprKind::Member {
                                    base: library,
                                    member: function,
                                },
                                span: span.to(end),
                            });
                        }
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

/// Parse with error recovery: the (possibly partial) program and every error.
pub fn parse_partial(tokens: Vec<Token>) -> (Program, Vec<Diagnostic>) {
    let mut p = Parser {
        tokens,
        pos: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
        depth: 0,
    };
    let program = p.program();
    (program, p.errors)
}

/// 解析 Token 序列；有錯誤時回傳全部錯誤（警告保存在 `Program::warnings`）。
pub fn parse(tokens: Vec<Token>) -> Result<Program, Vec<Diagnostic>> {
    let mut p = Parser {
        tokens,
        pos: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
        depth: 0,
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

    // ───────────── v0.0.3 ─────────────

    fn main_body(src: &str) -> Vec<Stmt> {
        parse_src(&format!("--main\n{src}\n--end\n"))
            .unwrap_or_else(|e| panic!("{e:?}"))
            .body
    }

    #[test]
    fn operator_precedence_v003() {
        // a || b && c == d + e * f  =>  Or(a, And(b, Eq(c, Add(d, Mul(e, f)))))
        match body_expr("f(a || b && c == d + e * f % g)") {
            ExprKind::FnCall { args, .. } => match &args[0].kind {
                ExprKind::Binary {
                    op: BinOp::Or, rhs, ..
                } => match &rhs.kind {
                    ExprKind::Binary {
                        op: BinOp::And,
                        rhs,
                        ..
                    } => match &rhs.kind {
                        ExprKind::Binary {
                            op: BinOp::Eq, rhs, ..
                        } => match &rhs.kind {
                            ExprKind::Binary {
                                op: BinOp::Add,
                                rhs,
                                ..
                            } => {
                                assert!(matches!(rhs.kind, ExprKind::Binary { op: BinOp::Rem, .. }))
                            }
                            other => panic!("{other:?}"),
                        },
                        other => panic!("{other:?}"),
                    },
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
        assert!(
            matches!(body_expr("f(!a == b)"), ExprKind::FnCall { args, .. }
            if matches!(&args[0].kind, ExprKind::Binary { op: BinOp::Eq, lhs, .. } if matches!(lhs.kind, ExprKind::Not(_))))
        );
        assert!(
            matches!(body_expr("f(true)"), ExprKind::FnCall { args, .. } if args[0].kind == ExprKind::Bool(true))
        );
        let e = parse_src("--main\nbool b = 1 < 2 < 3\n--end\n").unwrap_err();
        assert_eq!((e[0].code, e[0].span.col), ("E0110", 16));
    }

    #[test]
    fn if_else_chain() {
        let body = main_body(
            "if a >= 90 {\n  f(1)\n} else if a >= 60 {\n  f(2)\n}\nelse {\n  f(3)\n}\nf(4)",
        );
        assert_eq!(body.len(), 2);
        let Stmt::If {
            then_body,
            else_body: Some(else_body),
            ..
        } = &body[0]
        else {
            panic!("{body:?}")
        };
        assert_eq!(then_body.len(), 1);
        let Stmt::If {
            else_body: Some(last),
            ..
        } = &else_body[0]
        else {
            panic!()
        };
        assert_eq!(last.len(), 1);
        // nested if without else
        let body = main_body("if a {\n  if b {\n    f(1)\n  }\n}");
        assert!(
            matches!(&body[0], Stmt::If { then_body, else_body: None, .. } if matches!(then_body[0], Stmt::If { .. }))
        );
    }

    #[test]
    fn loops_and_assignments() {
        let body = main_body(
            "while i < 10 {\n  i += 1\n  if i == 5 {\n    continue\n  }\n  break\n}\n\
             for k in 0..n {\n}\nfor k in 1..=f(2) {\n  x %= 3\n}",
        );
        let Stmt::While { body: w, .. } = &body[0] else {
            panic!()
        };
        assert!(matches!(
            &w[0],
            Stmt::Assign {
                op: Some(BinOp::Add),
                ..
            }
        ));
        assert!(matches!(w[2], Stmt::Break(_)));
        assert!(matches!(&body[1], Stmt::For { var, inclusive: false, .. } if var.name == "k"));
        assert!(
            matches!(&body[2], Stmt::For { inclusive: true, end, body, .. }
            if matches!(end.kind, ExprKind::FnCall { .. }) && matches!(&body[0], Stmt::Assign { op: Some(BinOp::Rem), .. }))
        );
        for (src, op) in [
            ("x -= 1", BinOp::Sub),
            ("x *= 2", BinOp::Mul),
            ("x /= 2", BinOp::Div),
        ] {
            assert!(matches!(&main_body(src)[0], Stmt::Assign { op: Some(o), .. } if *o == op));
        }
    }

    #[test]
    fn globals_at_top_level() {
        let p = parse_src("int counter = 0\nbool on = true\nf {\n}\nstring s = \"x\"\n--run f\n")
            .unwrap();
        let names: Vec<&str> = p.globals.iter().map(|g| g.name.name.as_str()).collect();
        assert_eq!(names, vec!["counter", "on", "s"]);
        assert_eq!(p.functions.len(), 1);
        // other statements are still not allowed at the top level
        let e = parse_src("if true {\n}\n--main\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0104");
    }

    #[test]
    fn control_flow_syntax_errors() {
        let e = parse_src("--main\nif x\n  f()\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0101");
        assert!(e[0].help.as_deref().unwrap().contains("braces"));
        let e = parse_src("--main\nelse {\n}\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0111");
        let e = parse_src("--main\nfor i in 10 {\n}\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0101");
        assert!(e[0].help.as_deref().unwrap().contains("0..10"));
        // an unclosed `{` inside --main: one clear error, and `--end` still closes --main
        let e = parse_src("--main\nwhile x {\n  f()\n--end\n").unwrap_err();
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].code, e[0].span.line), ("E0109", 2));
    }

    #[test]
    fn missing_main_end() {
        let e = parse_src("--main\nio.print(1)\n").unwrap_err();
        assert_eq!(e[0].code, "E0103");
        assert!(e[0].message.contains("--main"));
    }
}
