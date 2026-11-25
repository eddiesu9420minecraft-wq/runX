//! 原始碼位置與編譯錯誤訊息。

use std::fmt;

/// 原始碼中的位置（行、列皆從 1 起算，列以 Unicode 字元計）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub line: u32,
    pub col: u32,
    /// 標示長度（字元數），至少 1。
    pub len: u32,
}

impl Span {
    pub fn new(line: u32, col: u32, len: u32) -> Self {
        Span {
            line,
            col,
            len: len.max(1),
        }
    }

    /// 從 `self` 起點延伸到 `other` 終點（僅限同一行；跨行時保留起點）。
    pub fn to(self, other: Span) -> Span {
        if self.line == other.line && other.col >= self.col {
            Span::new(self.line, self.col, other.col + other.len - self.col)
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
}

impl Diagnostic {
    pub fn new(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Diagnostic {
            severity: Severity::Error,
            code,
            message: message.into(),
            span,
        }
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

    /// 產生帶有原始碼片段與指示符號的錯誤文字。
    pub fn render(&self, file: &str, source: &str) -> String {
        let line_no = self.span.line.to_string();
        let pad = " ".repeat(line_no.len());
        let mut out = format!(
            "{}[{}]: {}\n{pad}--> {}:{}:{}\n",
            self.level(),
            self.code,
            self.message,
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
                "{pad} |\n{line_no} | {text}\n{pad} | {caret_pad}{}\n",
                "^".repeat(self.span.len as usize)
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
        let d = Diagnostic::new("E0207", "未定義的變數 `x`", Span::new(2, 5, 1));
        let s = d.render("a.rux", "--run\n    x\n--end\n");
        assert!(s.contains("--> a.rux:2:5"), "{s}");
        assert!(s.contains("2 |     x\n  |     ^"), "{s}");
    }
}
