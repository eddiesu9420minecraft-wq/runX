//! `runxc fmt`: the runX code formatter.
//!
//! Only whitespace changes; line breaks stay where they are (in runX a newline ends a
//! statement):
//! - 4-space indentation from `{` / `}` and `--main` … `--end`;
//! - one space around binary and assignment operators, after `,`, before `{`;
//!   none inside `( )`, around `.`, `..`, `..=`, or after a unary `-` / `!`;
//! - trailing whitespace removed, runs of blank lines collapsed to one, a single
//!   newline at the end; comments are kept as written.
//!
//! Safety: the result is accepted only if it produces exactly the same tokens as
//! the input. A file with lexical errors is not formatted.

use crate::diagnostic::Diagnostic;
use crate::lexer::{self, Token, TokenKind};

const INDENT: &str = "    ";

/// Split a line into code and a trailing `//` comment (outside string literals).
fn split_comment(line: &str) -> (&str, Option<&str>) {
    let mut in_str = false;
    let mut esc = false;
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            return (&line[..i], Some(&line[i..]));
        }
        i += 1;
    }
    (line, None)
}

fn is_binary_op(k: &TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        k,
        Plus | Minus
            | Star
            | Slash
            | Percent
            | EqEq
            | NotEq
            | Lt
            | Le
            | Gt
            | Ge
            | AndAnd
            | OrOr
            | Assign
            | PlusAssign
            | MinusAssign
            | StarAssign
            | SlashAssign
            | PercentAssign
            | Arrow
    )
}

/// Whether a `-` / `!` after `prev` is a unary operator.
fn unary_context(prev: Option<&TokenKind>) -> bool {
    use TokenKind::*;
    match prev {
        None => true,
        Some(k) => {
            is_binary_op(k)
                || matches!(
                    k,
                    LParen
                        | Comma
                        | Return
                        | If
                        | While
                        | In
                        | DotDot
                        | DotDotEq
                        | Not
                        | LBrace
                        | Run
                )
        }
    }
}

/// The text of one token, sliced from its line (keeps literals exactly as written).
fn token_text<'a>(line: &'a str, t: &Token) -> &'a str {
    let start = line
        .char_indices()
        .nth(t.span.col as usize - 1)
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    let end = line[start..]
        .char_indices()
        .nth(t.span.len as usize)
        .map(|(i, _)| start + i)
        .unwrap_or(line.len());
    &line[start..end]
}

/// Format the code part of one line.
fn format_code(code: &str, tokens: &[Token]) -> String {
    use TokenKind::*;
    let mut out = String::new();
    let mut prev: Option<&TokenKind> = None;
    let mut prev_unary = false;
    for t in tokens {
        let k = &t.kind;
        if matches!(k, Newline | Eof) {
            continue;
        }
        let unary = matches!(k, Minus | Not) && unary_context(prev);
        if let Some(p) = prev {
            let space = if matches!(k, Comma | RParen | RBracket | Dot | DotDot | DotDotEq)
                || matches!(p, LParen | LBracket | Dot | DotDot | DotDotEq)
                || prev_unary
            {
                false
            } else if *k == LParen {
                // `f(` and `add(int a)` stay together; `if (`, `= (` get a space.
                !matches!(p, Ident(_))
            } else if *k == LBracket {
                // `xs[i]`, `f()[0]`, `int[]` stay together; `= [1, 2]` gets a space.
                !matches!(p, Ident(_) | RParen | RBracket)
            } else {
                // Binary / assignment operators, `,`, words and literals.
                true
            };
            if space {
                out.push(' ');
            }
        }
        out.push_str(token_text(code, t));
        prev = Some(k);
        prev_unary = unary;
    }
    out
}

/// Token kinds of a source, with runs of newlines collapsed (for the safety check).
fn shape(source: &str) -> Result<Vec<TokenKind>, Vec<Diagnostic>> {
    let tokens = lexer::lex(source)?;
    let mut out: Vec<TokenKind> = Vec::new();
    for t in tokens {
        if t.kind == TokenKind::Newline && matches!(out.last(), Some(TokenKind::Newline) | None) {
            continue;
        }
        out.push(t.kind);
    }
    while matches!(out.last(), Some(TokenKind::Newline | TokenKind::Eof)) {
        out.pop();
    }
    Ok(out)
}

/// Format a whole file. Errors: the file has lexical errors, or (should never
/// happen) formatting would change the tokens.
pub fn format_source(source: &str) -> Result<String, String> {
    let had_bom = source.starts_with('\u{feff}');
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let before = shape(body).map_err(|d| {
        format!(
            "cannot format a file with lexical errors ({}:{}: {})",
            d[0].span.line, d[0].span.col, d[0].message
        )
    })?;
    // Keep the file's line endings.
    let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::new();
    if had_bom {
        out.push('\u{feff}');
    }
    let mut depth: i32 = 0;
    let mut blank_run = 0;
    let mut wrote_any = false;
    for raw in body.split('\n') {
        let line = raw.trim_end_matches('\r');
        let (code, comment) = split_comment(line);
        let code_trim = code.trim();
        if code_trim.is_empty() && comment.is_none() {
            blank_run += 1;
            continue;
        }
        if wrote_any && blank_run > 0 {
            out.push_str(nl);
        }
        blank_run = 0;
        wrote_any = true;

        let tokens = lexer::lex(code_trim).unwrap_or_default();
        let kinds: Vec<&TokenKind> = tokens
            .iter()
            .map(|t| &t.kind)
            .filter(|k| !matches!(k, TokenKind::Newline | TokenKind::Eof))
            .collect();
        let leading_close = kinds.first().is_some_and(|k| **k == TokenKind::RBrace) as i32;
        let is_end = kinds.first().is_some_and(|k| **k == TokenKind::End);
        if is_end {
            depth = (depth - 1).max(0);
        }
        let indent = (depth - leading_close).max(0) as usize;
        let text = if tokens.is_empty() {
            code_trim.to_string()
        } else {
            format_code(code_trim, &tokens)
        };
        let mut l = INDENT.repeat(if text.is_empty() && comment.is_some() {
            depth.max(0) as usize
        } else {
            indent
        });
        l.push_str(&text);
        if let Some(c) = comment {
            if !text.is_empty() {
                l.push(' ');
            }
            l.push_str(c.trim_end());
        }
        out.push_str(l.trim_end());
        out.push_str(nl);

        let opens = kinds.iter().filter(|k| ***k == TokenKind::LBrace).count() as i32;
        let closes = kinds.iter().filter(|k| ***k == TokenKind::RBrace).count() as i32;
        depth = (depth + opens - closes).max(0);
        if matches!(kinds.as_slice(), [TokenKind::Main] | [TokenKind::Run]) {
            depth += 1;
        }
    }
    let after = shape(out.trim_start_matches('\u{feff}')).map_err(|_| {
        "internal formatter error: the result does not tokenize; the file was not changed"
            .to_string()
    })?;
    if before != after {
        return Err(
            "internal formatter error: the result would change the program; the file was not changed"
                .into(),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_spacing_and_indentation() {
        let src = "--init using io\n\n\n\nadd(int a,int b)->int{\nreturn a+b   \n}\n--main\nint x=-5\nif x<0&&!false{\nio.print( add(x,-1) )   // note\n}else{\nfor i in 0..=3{\nx+=i*2\n}\n}\n--end\n\n\n";
        let want = "--init using io\n\nadd(int a, int b) -> int {\n    return a + b\n}\n--main\n    int x = -5\n    if x < 0 && !false {\n        io.print(add(x, -1)) // note\n    } else {\n        for i in 0..=3 {\n            x += i * 2\n        }\n    }\n--end\n";
        assert_eq!(format_source(src).unwrap(), want);
        // Idempotent, and the result compiles exactly like the input.
        assert_eq!(format_source(want).unwrap(), want);
        crate::compile(want).unwrap();
    }

    #[test]
    fn keeps_strings_comments_and_literals() {
        let src = "--init using io\n// header comment\n--main\n  io.print(\"a  //  b\")    // trailing\n  io.print(1_000_000)\n      // indented comment\n--end\n";
        let out = format_source(src).unwrap();
        assert!(
            out.contains("    io.print(\"a  //  b\") // trailing\n"),
            "{out}"
        );
        assert!(out.contains("    io.print(1_000_000)\n"), "{out}");
        assert!(out.contains("    // indented comment\n"), "{out}");
        assert!(
            out.starts_with("--init using io\n// header comment\n"),
            "{out}"
        );
    }

    #[test]
    fn unary_and_binary_minus() {
        let out =
            format_source("--main\nint a=1\nint b=a- -a\nint c=(a)-1\nreturn\n--end\n").unwrap();
        assert!(out.contains("int b = a - -a"), "{out}");
        assert!(out.contains("int c = (a) - 1"), "{out}");
    }

    #[test]
    fn arrays() {
        let out = format_source(
            "--init using array\n--main\nint[] xs=[1,2 ,3]\nxs[ 0 ]+=xs [1]*2\nio.print(f()[0])\n--end\n",
        )
        .unwrap();
        assert!(out.contains("    int[] xs = [1, 2, 3]\n"), "{out}");
        assert!(out.contains("    xs[0] += xs[1] * 2\n"), "{out}");
        assert!(out.contains("io.print(f()[0])"), "{out}");
    }

    #[test]
    fn refuses_lexical_errors() {
        assert!(format_source("--main\nint x = 1 & 2\n--end\n").is_err());
        assert!(format_source("--main\n\"open\n--end\n").is_err());
    }

    #[test]
    fn crlf_and_bom() {
        let out = format_source("\u{feff}--main\r\nint x=1\r\n--end\r\n").unwrap();
        assert_eq!(out, "\u{feff}--main\r\n    int x = 1\r\n--end\r\n");
    }
}
