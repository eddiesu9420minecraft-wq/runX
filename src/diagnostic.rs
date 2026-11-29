//! 原始碼位置與編譯錯誤訊息。

use std::fmt;

/// 原始碼中的位置（行、列皆從 1 起算，列以 Unicode 字元計）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub line: u32,
    pub col: u32,
    /// 標示長度（字元數），至少 1。
    pub len: u32,
    /// Source file index (0: the file being compiled; modules get 1, 2, …).
    pub file: u16,
}

impl Span {
    pub fn new(line: u32, col: u32, len: u32) -> Self {
        Span {
            line,
            col,
            len: len.max(1),
            file: 0,
        }
    }

    /// The same position in source file `file`.
    pub fn in_file(mut self, file: u16) -> Span {
        self.file = file;
        self
    }

    /// 從 `self` 起點延伸到 `other` 終點（僅限同一行；跨行時保留起點）。
    pub fn to(self, other: Span) -> Span {
        if self.line == other.line && other.col >= self.col {
            Span::new(self.line, self.col, other.col + other.len - self.col).in_file(self.file)
        } else {
            self
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// 診斷等級。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// 一則編譯錯誤或警告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    /// Optional suggestion, rendered as `= help: ...`.
    pub help: Option<String>,
}

impl Diagnostic {
    pub fn new(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Diagnostic {
            severity: Severity::Error,
            code,
            message: message.into(),
            span,
            help: None,
        }
    }

    /// Attach a suggestion (rendered as `= help: ...`).
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn warning(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            ..Diagnostic::new(code, message, span)
        }
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    pub fn level(&self) -> &'static str {
        match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }

    /// Render in the rustc style, with the source line and a caret marker.
    pub fn render(&self, file: &str, source: &str) -> String {
        self.render_styled(file, source, false)
    }

    /// Like [`Diagnostic::render`], optionally with ANSI colors.
    pub fn render_styled(&self, file: &str, source: &str, color: bool) -> String {
        let paint = |code: &str, s: &str| {
            if color {
                format!("\x1b[{code}m{s}\x1b[0m")
            } else {
                s.to_string()
            }
        };
        let level_color = if self.is_error() { "1;31" } else { "1;33" };
        let line_no = self.span.line.to_string();
        let pad = " ".repeat(line_no.len());
        let bar = paint("1;34", "|");
        let mut out = format!(
            "{}{}\n{pad}{} {}:{}:{}\n",
            paint(level_color, &format!("{}[{}]", self.level(), self.code)),
            paint("1", &format!(": {}", self.message)),
            paint("1;34", "-->"),
            file,
            self.span.line,
            self.span.col
        );
        if let Some(text) = source
            .lines()
            .nth(self.span.line.saturating_sub(1) as usize)
        {
            let text = text.trim_end_matches('\r');
            let caret_pad: String = text
                .chars()
                .take(self.span.col.saturating_sub(1) as usize)
                .map(|c| if c == '\t' { '\t' } else { ' ' })
                .collect();
            out.push_str(&format!(
                "{pad} {bar}\n{} {bar} {text}\n{pad} {bar} {caret_pad}{}\n",
                paint("1;34", &line_no),
                paint(level_color, &"^".repeat(self.span.len as usize))
            ));
        }
        if let Some(help) = &self.help {
            out.push_str(&format!(
                "{pad} {bar}\n{pad} {} {help}\n",
                paint("1;34", "= help:")
            ));
        }
        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: {}[{}]: {}",
            self.span.line,
            self.span.col,
            self.level(),
            self.code,
            self.message
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_points_at_column() {
        let d = Diagnostic::new(
            "E0207",
            "cannot find variable `x` in this scope",
            Span::new(2, 5, 1),
        );
        let s = d.render("a.rux", "--run\n    x\n--end\n");
        assert!(s.contains("--> a.rux:2:5"), "{s}");
        assert!(s.contains("2 |     x\n  |     ^"), "{s}");
    }
}
