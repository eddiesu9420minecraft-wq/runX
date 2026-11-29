//! 詞法分析：把原始碼切成 Token。

use crate::diagnostic::{Diagnostic, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// `--init`
    Init,
    /// `--run`
    Run,
    /// `--main`
    Main,
    /// `--end`
    End,
    /// `return`
    Return,
    /// `using`
    Using,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    /// `const`
    Const,
    /// `extern`
    Extern,
    /// `struct`
    Struct,
    True,
    False,
    Ident(String),
    Int(i64),
    Str(String),
    Plus,
    Minus,
    Star,
    Slash,
    /// `%`
    Percent,
    /// `!`
    Not,
    /// `==`
    EqEq,
    /// `!=`
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `+=` `-=` `*=` `/=` `%=`
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    /// `..`
    DotDot,
    /// `..=`
    DotDotEq,
    LParen,
    RParen,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    LBrace,
    RBrace,
    /// `->`
    Arrow,
    Comma,
    Dot,
    Assign,
    Newline,
    Eof,
}

impl TokenKind {
    /// 給錯誤訊息用的描述。
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Init => "`--init`".into(),
            TokenKind::Run => "`--run`".into(),
            TokenKind::Main => "`--main`".into(),
            TokenKind::End => "`--end`".into(),
            TokenKind::Return => "`return`".into(),
            TokenKind::Using => "`using`".into(),
            TokenKind::If => "`if`".into(),
            TokenKind::Else => "`else`".into(),
            TokenKind::While => "`while`".into(),
            TokenKind::For => "`for`".into(),
            TokenKind::In => "`in`".into(),
            TokenKind::Break => "`break`".into(),
            TokenKind::Continue => "`continue`".into(),
            TokenKind::Const => "`const`".into(),
            TokenKind::Extern => "`extern`".into(),
            TokenKind::Struct => "`struct`".into(),
            TokenKind::True => "`true`".into(),
            TokenKind::False => "`false`".into(),
            TokenKind::Percent => "`%`".into(),
            TokenKind::Not => "`!`".into(),
            TokenKind::EqEq => "`==`".into(),
            TokenKind::NotEq => "`!=`".into(),
            TokenKind::Lt => "`<`".into(),
            TokenKind::Le => "`<=`".into(),
            TokenKind::Gt => "`>`".into(),
            TokenKind::Ge => "`>=`".into(),
            TokenKind::AndAnd => "`&&`".into(),
            TokenKind::OrOr => "`||`".into(),
            TokenKind::PlusAssign => "`+=`".into(),
            TokenKind::MinusAssign => "`-=`".into(),
            TokenKind::StarAssign => "`*=`".into(),
            TokenKind::SlashAssign => "`/=`".into(),
            TokenKind::PercentAssign => "`%=`".into(),
            TokenKind::DotDot => "`..`".into(),
            TokenKind::DotDotEq => "`..=`".into(),
            TokenKind::Ident(s) => format!("identifier `{s}`"),
            TokenKind::Int(v) => format!("integer `{v}`"),
            TokenKind::Str(_) => "string literal".into(),
            TokenKind::Plus => "`+`".into(),
            TokenKind::Minus => "`-`".into(),
            TokenKind::Star => "`*`".into(),
            TokenKind::Slash => "`/`".into(),
            TokenKind::LParen => "`(`".into(),
            TokenKind::LBracket => "`[`".into(),
            TokenKind::RBracket => "`]`".into(),
            TokenKind::RParen => "`)`".into(),
            TokenKind::LBrace => "`{`".into(),
            TokenKind::RBrace => "`}`".into(),
            TokenKind::Arrow => "`->`".into(),
            TokenKind::Comma => "`,`".into(),
            TokenKind::Dot => "`.`".into(),
            TokenKind::Assign => "`=`".into(),
            TokenKind::Newline => "newline".into(),
            TokenKind::Eof => "end of file".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    line: u32,
    col: u32,
    tokens: Vec<Token>,
    errors: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn peek(&mut self) -> Option<char> {
        self.chars.peek().copied()
    }

    fn peek2(&self) -> (Option<char>, Option<char>) {
        let mut it = self.chars.clone();
        (it.next(), it.next())
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.next()?;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn push(&mut self, kind: TokenKind, line: u32, col: u32) {
        let len = if self.line == line { self.col - col } else { 1 };
        self.tokens.push(Token {
            kind,
            span: Span::new(line, col, len),
        });
    }

    fn run(mut self) -> (Vec<Token>, Vec<Diagnostic>) {
        while let Some(c) = self.peek() {
            let (line, col) = (self.line, self.col);
            match c {
                ' ' | '\t' | '\r' => {
                    self.bump();
                }
                '\n' => {
                    self.bump();
                    self.tokens.push(Token {
                        kind: TokenKind::Newline,
                        span: Span::new(line, col, 1),
                    });
                }
                '/' if self.peek2().1 == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                '-' if self.peek2().1 == Some('>') => {
                    self.bump();
                    self.bump();
                    self.push(TokenKind::Arrow, line, col);
                }
                '-' if matches!(self.peek2(), (_, Some('-'))) && self.directive_follows() => {
                    self.directive(line, col)
                }
                '0'..='9' => self.number(line, col),
                '"' => self.string(line, col),
                c if c.is_alphabetic() || c == '_' => {
                    let word = self.word();
                    let kind = match word.as_str() {
                        "using" => TokenKind::Using,
                        "return" => TokenKind::Return,
                        "if" => TokenKind::If,
                        "else" => TokenKind::Else,
                        "while" => TokenKind::While,
                        "for" => TokenKind::For,
                        "in" => TokenKind::In,
                        "break" => TokenKind::Break,
                        "continue" => TokenKind::Continue,
                        "const" => TokenKind::Const,
                        "extern" => TokenKind::Extern,
                        "struct" => TokenKind::Struct,
                        "true" => TokenKind::True,
                        "false" => TokenKind::False,
                        _ => TokenKind::Ident(word),
                    };
                    self.push(kind, line, col);
                }
                _ if self.operator(c, line, col) => {}
                _ => {
                    self.bump();
                    let kind = match c {
                        '+' => TokenKind::Plus,
                        '-' => TokenKind::Minus,
                        '*' => TokenKind::Star,
                        '/' => TokenKind::Slash,
                        '(' => TokenKind::LParen,
                        '[' => TokenKind::LBracket,
                        ']' => TokenKind::RBracket,
                        '{' => TokenKind::LBrace,
                        '}' => TokenKind::RBrace,
                        ')' => TokenKind::RParen,
                        ',' => TokenKind::Comma,
                        '.' => TokenKind::Dot,
                        '=' => TokenKind::Assign,
                        other => {
                            self.errors.push(Diagnostic::new(
                                "E0001",
                                format!("unknown character `{other}`"),
                                Span::new(line, col, 1),
                            ));
                            continue;
                        }
                    };
                    self.push(kind, line, col);
                }
            }
        }
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span::new(self.line, self.col, 1),
        });
        (self.tokens, self.errors)
    }

    /// Two- and three-character operators (`==`, `&&`, `+=`, `..=`, …) and the
    /// single-character ones that only exist since v0.0.3 (`%`, `!`, `<`, `>`).
    fn operator(&mut self, c: char, line: u32, col: u32) -> bool {
        let next = self.peek2().1;
        let two = |k| Some((k, 2));
        let found = match (c, next) {
            ('=', Some('=')) => two(TokenKind::EqEq),
            ('!', Some('=')) => two(TokenKind::NotEq),
            ('<', Some('=')) => two(TokenKind::Le),
            ('>', Some('=')) => two(TokenKind::Ge),
            ('&', Some('&')) => two(TokenKind::AndAnd),
            ('|', Some('|')) => two(TokenKind::OrOr),
            ('+', Some('=')) => two(TokenKind::PlusAssign),
            ('-', Some('=')) => two(TokenKind::MinusAssign),
            ('*', Some('=')) => two(TokenKind::StarAssign),
            ('/', Some('=')) => two(TokenKind::SlashAssign),
            ('%', Some('=')) => two(TokenKind::PercentAssign),
            ('.', Some('.')) => {
                let mut it = self.chars.clone();
                it.next();
                it.next();
                if it.next() == Some('=') {
                    Some((TokenKind::DotDotEq, 3))
                } else {
                    two(TokenKind::DotDot)
                }
            }
            ('%', _) => Some((TokenKind::Percent, 1)),
            ('!', _) => Some((TokenKind::Not, 1)),
            ('<', _) => Some((TokenKind::Lt, 1)),
            ('>', _) => Some((TokenKind::Gt, 1)),
            ('&' | '|', _) => {
                self.bump();
                self.errors.push(
                    Diagnostic::new(
                        "E0001",
                        format!("unknown character `{c}`"),
                        Span::new(line, col, 1),
                    )
                    .with_help(format!(
                        "use `{c}{c}` for logical {}",
                        if c == '&' { "AND" } else { "OR" }
                    )),
                );
                return true;
            }
            _ => None,
        };
        let Some((kind, n)) = found else {
            return false;
        };
        for _ in 0..n {
            self.bump();
        }
        self.push(kind, line, col);
        true
    }

    /// `--` 後面緊接著字母才視為指令（例如 `--init`）。
    fn directive_follows(&self) -> bool {
        let mut it = self.chars.clone();
        it.next();
        it.next();
        matches!(it.next(), Some(c) if c.is_alphabetic())
    }

    fn word(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' {
                s.push(c);
                self.bump();
            } else {
                break;
            }
        }
        s
    }

    fn directive(&mut self, line: u32, col: u32) {
        self.bump();
        self.bump();
        let word = self.word();
        let kind = match word.as_str() {
            "init" => TokenKind::Init,
            "run" => TokenKind::Run,
            "main" => TokenKind::Main,
            "end" => TokenKind::End,
            _ => {
                self.errors.push(
                    Diagnostic::new(
                        "E0005",
                        format!("unknown directive `--{word}`"),
                        Span::new(line, col, self.col - col),
                    )
                    .with_help("expected one of `--init`, `--run`, `--main`, `--end`"),
                );
                return;
            }
        };
        self.push(kind, line, col);
    }

    fn number(&mut self, line: u32, col: u32) {
        let mut digits = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == '_' {
                if c != '_' {
                    digits.push(c);
                }
                self.bump();
            } else {
                break;
            }
        }
        if matches!(self.peek(), Some(c) if c.is_alphabetic()) {
            let rest = self.word();
            self.errors.push(Diagnostic::new(
                "E0001",
                format!("invalid numeric literal `{digits}{rest}`"),
                Span::new(line, col, self.col - col),
            ));
            return;
        }
        match digits.parse::<i64>() {
            Ok(v) => self.push(TokenKind::Int(v), line, col),
            Err(_) => self.errors.push(Diagnostic::new(
                "E0004",
                format!("integer literal `{digits}` is out of range for `int`"),
                Span::new(line, col, self.col - col),
            )),
        }
    }

    fn string(&mut self, line: u32, col: u32) {
        self.bump(); // 開頭的 "
        let mut value = String::new();
        loop {
            let (el, ec) = (self.line, self.col);
            match self.peek() {
                None | Some('\n') => {
                    self.errors.push(Diagnostic::new(
                        "E0002",
                        "unterminated string literal",
                        Span::new(line, col, 1),
                    ));
                    return;
                }
                Some('"') => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    self.bump();
                    let esc = self.bump();
                    match esc {
                        Some('n') => value.push('\n'),
                        Some('t') => value.push('\t'),
                        Some('r') => value.push('\r'),
                        Some('0') => value.push('\0'),
                        Some('\\') => value.push('\\'),
                        Some('"') => value.push('"'),
                        Some('\n') | None => {
                            self.errors.push(Diagnostic::new(
                                "E0002",
                                "unterminated string literal",
                                Span::new(line, col, 1),
                            ));
                            return;
                        }
                        Some(other) => self.errors.push(Diagnostic::new(
                            "E0003",
                            format!("unknown character escape `\\{other}`"),
                            Span::new(el, ec, 2),
                        )),
                    }
                }
                Some(c) => {
                    value.push(c);
                    self.bump();
                }
            }
        }
        self.push(TokenKind::Str(value), line, col);
    }
}

/// 將原始碼轉為 Token 序列；有錯誤時回傳全部錯誤。
pub fn lex(source: &str) -> Result<Vec<Token>, Vec<Diagnostic>> {
    lex_file(source, 0)
}

/// Like [`lex`], for source file number `file` (stored in every span).
pub fn lex_file(source: &str, file: u16) -> Result<Vec<Token>, Vec<Diagnostic>> {
    lex_inner(source)
        .map_err(|mut errs| {
            for e in &mut errs {
                e.span.file = file;
            }
            errs
        })
        .map(|mut toks| {
            for t in &mut toks {
                t.span.file = file;
            }
            toks
        })
}

fn lex_inner(source: &str) -> Result<Vec<Token>, Vec<Diagnostic>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let lexer = Lexer {
        chars: source.chars().peekable(),
        line: 1,
        col: 1,
        tokens: Vec::new(),
        errors: Vec::new(),
    };
    let (tokens, errors) = lexer.run();
    if errors.is_empty() {
        Ok(tokens)
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TokenKind::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(src).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn directives_and_using() {
        assert_eq!(
            kinds("--init using io\n--run\n--end"),
            vec![
                Init,
                Using,
                Ident("io".into()),
                Newline,
                Run,
                Newline,
                End,
                Eof
            ]
        );
    }

    #[test]
    fn arithmetic_and_double_minus() {
        assert_eq!(kinds("1 - -2"), vec![Int(1), Minus, Minus, Int(2), Eof]);
        assert_eq!(
            kinds("a--1"),
            vec![Ident("a".into()), Minus, Minus, Int(1), Eof]
        );
        assert_eq!(
            kinds("(3*4)/2+1"),
            vec![
                LParen,
                Int(3),
                Star,
                Int(4),
                RParen,
                Slash,
                Int(2),
                Plus,
                Int(1),
                Eof
            ]
        );
    }

    #[test]
    fn strings_with_escapes() {
        assert_eq!(kinds(r#""a\n\"b\"""#), vec![Str("a\n\"b\"".into()), Eof]);
        assert_eq!(kinds("\"你好\""), vec![Str("你好".into()), Eof]);
    }

    #[test]
    fn v002_tokens() {
        assert_eq!(
            kinds(
                "--main
add(int a) -> int { return a }
--end"
            ),
            vec![
                Main,
                Newline,
                Ident("add".into()),
                LParen,
                Ident("int".into()),
                Ident("a".into()),
                RParen,
                Arrow,
                Ident("int".into()),
                LBrace,
                Return,
                Ident("a".into()),
                RBrace,
                Newline,
                End,
                Eof
            ]
        );
        // `- >` is not an arrow (since v0.0.3 `>` is the greater-than operator)
        assert_eq!(
            kinds("a - >b"),
            vec![Ident("a".into()), Minus, Gt, Ident("b".into()), Eof]
        );
    }

    #[test]
    fn v003_operators_and_keywords() {
        assert_eq!(
            kinds("a == b != c < d <= e > f >= g && !h || i % j"),
            vec![
                Ident("a".into()),
                EqEq,
                Ident("b".into()),
                NotEq,
                Ident("c".into()),
                Lt,
                Ident("d".into()),
                Le,
                Ident("e".into()),
                Gt,
                Ident("f".into()),
                Ge,
                Ident("g".into()),
                AndAnd,
                Not,
                Ident("h".into()),
                OrOr,
                Ident("i".into()),
                Percent,
                Ident("j".into()),
                Eof
            ]
        );
        assert_eq!(
            kinds("x += 1 -= *= /= %= = =="),
            vec![
                Ident("x".into()),
                PlusAssign,
                Int(1),
                MinusAssign,
                StarAssign,
                SlashAssign,
                PercentAssign,
                Assign,
                EqEq,
                Eof
            ]
        );
        assert_eq!(
            kinds("for i in 0..10 1..=n"),
            vec![
                For,
                Ident("i".into()),
                In,
                Int(0),
                DotDot,
                Int(10),
                Int(1),
                DotDotEq,
                Ident("n".into()),
                Eof
            ]
        );
        assert_eq!(
            kinds("if else while break continue true false bool"),
            vec![
                If,
                Else,
                While,
                Break,
                Continue,
                True,
                False,
                Ident("bool".into()),
                Eof
            ]
        );
        // `--end` / `->` / `-=` / `- -` stay distinct
        assert_eq!(
            kinds("a -= -1"),
            vec![Ident("a".into()), MinusAssign, Minus, Int(1), Eof]
        );
        let e = lex("a & b").unwrap_err();
        assert_eq!((e[0].code, e[0].span.col), ("E0001", 3));
        assert!(e[0].help.as_deref().unwrap().contains("&&"));
    }

    #[test]
    fn comments_are_skipped() {
        assert_eq!(
            kinds("x // note\ny"),
            vec![Ident("x".into()), Newline, Ident("y".into()), Eof]
        );
    }

    #[test]
    fn spans_track_line_and_column() {
        let toks = lex("--run\n    io.print(1)").unwrap();
        let io = &toks[2];
        assert_eq!(io.kind, Ident("io".into()));
        assert_eq!(io.span, Span::new(2, 5, 2));
    }

    #[test]
    fn errors() {
        let e = lex("x = 99999999999999999999").unwrap_err();
        assert_eq!(e[0].code, "E0004");
        assert_eq!(e[0].span.col, 5);
        let e = lex("\"abc").unwrap_err();
        assert_eq!(e[0].code, "E0002");
        let e = lex("a $ b").unwrap_err();
        assert_eq!((e[0].code, e[0].span.col), ("E0001", 3));
        let e = lex("--start").unwrap_err();
        assert_eq!(e[0].code, "E0005");
        let e = lex(r#""\q""#).unwrap_err();
        assert_eq!(e[0].code, "E0003");
    }
}
