//! `runxc lsp`: a Language Server Protocol server for runX (stdio).
//!
//! Every feature runs on the compiler's own front end ([`crate::analyze`]), so the
//! editor sees exactly the diagnostics `runxc` reports:
//!
//! - diagnostics on open / change (lexer, parser and type errors, warnings);
//! - hover (types of variables, function signatures, standard library docs);
//! - go to definition, find references, document highlights, rename;
//! - completion (keywords, types, directives, libraries, `io.` members, functions,
//!   globals, and the locals of the enclosing function or `--main`);
//! - document symbols, formatting (`runxc fmt`).
//!
//! Positions: LSP lines / UTF-16 columns are 0-based; runX spans are 1-based lines
//! and Unicode-character columns.

use std::collections::HashMap;
use std::io::{BufReader, Write};

use serde_json::{Value, json};

use crate::Analysis;
use crate::ast::EntryItem;
use crate::diagnostic::{Diagnostic, Severity, Span};
use crate::rpc::{self, pos};
use crate::stdlib;
use crate::typeck::{SymDef, SymKind};

struct Doc {
    text: String,
    analysis: Analysis,
}

const KEYWORDS: &[(&str, &str)] = &[
    ("if", "if <bool> { … } else { … }"),
    ("else", "else { … } / else if <bool> { … }"),
    ("while", "while <bool> { … }"),
    ("for", "for i in a..b { … }  (a..=b includes b)"),
    ("in", "for <var> in <start>..<end>"),
    ("return", "return / return <value>"),
    ("break", "leave the innermost loop"),
    ("continue", "next iteration of the innermost loop"),
    ("true", "bool literal"),
    ("false", "bool literal"),
];
const TYPES: &[(&str, &str)] = &[
    ("int", "64-bit signed integer"),
    ("bool", "true or false"),
    (
        "string",
        "immutable UTF-8 string (needs `--init using string`)",
    ),
];
const DIRECTIVES: &[(&str, &str)] = &[
    ("--init using", "load a standard library: io, string, shell"),
    ("--main", "the main block, ended by --end"),
    ("--end", "ends the --main block"),
    (
        "--run",
        "run a function: --run main, --run add(1, 2), --run shell(\"…\")",
    ),
];

fn lsp_pos(text: &str, line: u32, col: u32) -> Value {
    let l = pos::line_text(text, line);
    json!({ "line": line.saturating_sub(1), "character": pos::char_col_to_utf16(l, col) })
}

fn lsp_range(text: &str, s: Span) -> Value {
    json!({ "start": lsp_pos(text, s.line, s.col), "end": lsp_pos(text, s.line, s.col + s.len) })
}

/// LSP position → (1-based line, 1-based character column).
fn from_lsp(text: &str, p: &Value) -> (u32, u32) {
    let line = p["line"].as_u64().unwrap_or(0) as u32 + 1;
    let ch = p["character"].as_u64().unwrap_or(0) as u32;
    (line, pos::utf16_to_char_col(pos::line_text(text, line), ch))
}

fn diagnostic_json(text: &str, d: &Diagnostic) -> Value {
    let mut message = d.message.clone();
    if let Some(h) = &d.help {
        message.push_str("\nhelp: ");
        message.push_str(h);
    }
    json!({
        "range": lsp_range(text, d.span),
        "severity": if d.severity == Severity::Error { 1 } else { 2 },
        "code": d.code,
        "source": "runxc",
        "message": message,
    })
}

fn kind_label(k: SymKind) -> &'static str {
    match k {
        SymKind::Function => "function",
        SymKind::Global => "global variable",
        SymKind::Param => "parameter",
        SymKind::Local => "local variable",
        SymKind::LoopVar => "loop variable (read-only)",
        SymKind::Library => "library",
        SymKind::Builtin => "standard library function",
    }
}

fn hover_text(d: &SymDef) -> String {
    let code = match d.kind {
        SymKind::Function | SymKind::Builtin | SymKind::Library => d.detail.clone(),
        _ => format!("{} {}", d.detail, d.name),
    };
    let mut s = format!("```runx\n{code}\n```\n{}", kind_label(d.kind));
    if !d.container.is_empty() {
        s.push_str(&format!(" in `{}`", d.container));
    }
    s
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_alphabetic() || f == '_')
        && c.all(|c| c.is_alphanumeric() || c == '_')
}

const RESERVED_NAMES: &[&str] = &[
    "int", "bool", "string", "void", "return", "using", "if", "else", "while", "for", "in",
    "break", "continue", "true", "false", "io", "shell",
];

struct Server {
    docs: HashMap<String, Doc>,
    out: Box<dyn Write>,
    shutdown: bool,
}

impl Server {
    fn send(&mut self, msg: Value) {
        let _ = rpc::write_message(&mut self.out, &msg);
    }

    fn reply(&mut self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn error(&mut self, id: &Value, code: i64, message: &str) {
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn update(&mut self, uri: &str, text: String) {
        let analysis = crate::analyze(&text);
        let diags: Vec<Value> = analysis
            .diagnostics
            .iter()
            .map(|d| diagnostic_json(&text, d))
            .collect();
        self.docs.insert(uri.to_string(), Doc { text, analysis });
        self.notify(
            "textDocument/publishDiagnostics",
            json!({ "uri": uri, "diagnostics": diags }),
        );
    }

    /// Definition under the cursor: (document, def index).
    fn def_at(&self, params: &Value) -> Option<(&Doc, usize)> {
        let doc = self.docs.get(params["textDocument"]["uri"].as_str()?)?;
        let (line, col) = from_lsp(&doc.text, &params["position"]);
        let d = doc.analysis.index.at(line, col)?;
        Some((doc, d))
    }

    /// Definition span + uses of `def` (definition first when it is user code).
    fn occurrences(doc: &Doc, def: usize, include_decl: bool) -> Vec<Span> {
        let mut v = Vec::new();
        if include_decl && let Some(s) = doc.analysis.index.defs[def].span {
            v.push(s);
        }
        v.extend(doc.analysis.index.uses(def));
        v
    }

    fn completion(&self, params: &Value) -> Value {
        let Some(doc) = params["textDocument"]["uri"]
            .as_str()
            .and_then(|u| self.docs.get(u))
        else {
            return json!([]);
        };
        let (line, col) = from_lsp(&doc.text, &params["position"]);
        let before: String = pos::line_text(&doc.text, line)
            .chars()
            .take(col.saturating_sub(1) as usize)
            .collect();
        let item = |label: &str, kind: u32, detail: &str| json!({ "label": label, "kind": kind, "detail": detail });
        let mut items = Vec::new();
        // `io.` / `string.`: members of a library.
        let trimmed = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        if let Some(lib) = trimmed.strip_suffix('.') {
            let lib: String = lib
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            for f in stdlib::functions_of(&lib) {
                if lib == "shell" {
                    continue;
                }
                let detail = crate::typeck::builtin_detail(&lib, f).unwrap_or("");
                items.push(item(f, 3, detail));
            }
            return json!({ "isIncomplete": false, "items": items });
        }
        let t = before.trim_start();
        if t.starts_with("--init using") {
            for l in stdlib::LIBRARIES {
                items.push(item(
                    l,
                    9,
                    &format!("library: {}", stdlib::functions_of(l).join(", ")),
                ));
            }
            return json!({ "isIncomplete": false, "items": items });
        }
        if t.starts_with("--") || t == "-" {
            // Replace what was typed on the line (`-`, `--ma`) with the directive.
            let start = lsp_pos(&doc.text, line, col - t.chars().count() as u32);
            let end = lsp_pos(&doc.text, line, col);
            for (d, help) in DIRECTIVES {
                if d.starts_with(t) {
                    items.push(json!({
                        "label": d, "kind": 14, "detail": help, "filterText": d,
                        "textEdit": { "range": { "start": start, "end": end }, "newText": d },
                    }));
                }
            }
            return json!({ "isIncomplete": false, "items": items });
        }
        for (k, d) in KEYWORDS {
            items.push(item(k, 14, d));
        }
        for (k, d) in TYPES {
            items.push(item(k, 25, d));
        }
        for l in stdlib::LIBRARIES {
            if *l == "shell" {
                items.push(item(
                    "shell",
                    3,
                    crate::typeck::builtin_detail("", "shell").unwrap_or(""),
                ));
            } else {
                items.push(item(
                    l,
                    9,
                    &format!("library: {}", stdlib::functions_of(l).join(", ")),
                ));
            }
        }
        let container = self.container_at(doc, line);
        for d in &doc.analysis.index.defs {
            let Some(span) = d.span else { continue };
            match d.kind {
                SymKind::Function => items.push(item(&d.name, 3, &d.detail)),
                SymKind::Global => items.push(item(&d.name, 6, &format!("{} (global)", d.detail))),
                SymKind::Param | SymKind::Local | SymKind::LoopVar
                    if d.container == container && span.line <= line =>
                {
                    items.push(item(&d.name, 6, &d.detail))
                }
                _ => {}
            }
        }
        // One entry per label (shadowed variables appear once).
        let mut seen = std::collections::HashSet::new();
        items.retain(|i| seen.insert(i["label"].as_str().unwrap_or("").to_string()));
        json!({ "isIncomplete": false, "items": items })
    }

    /// Name of the function or block that contains `line`.
    fn container_at(&self, doc: &Doc, line: u32) -> String {
        let Some(p) = &doc.analysis.program else {
            return String::new();
        };
        let mut starts: Vec<(u32, String)> = p
            .functions
            .iter()
            .map(|f| (f.name.span.line, f.name.name.clone()))
            .collect();
        for e in &p.entry {
            match e {
                EntryItem::Main(s) => starts.push((s.line, "--main".into())),
                EntryItem::Run(r) => starts.push((r.span.line, "--run".into())),
            }
        }
        for g in &p.globals {
            starts.push((g.name.span.line, String::new()));
        }
        starts.sort();
        starts
            .into_iter()
            .rev()
            .find(|(l, _)| *l <= line)
            .map(|(_, n)| n)
            .unwrap_or_default()
    }

    fn symbols(&self, uri: &str) -> Value {
        let Some(doc) = self.docs.get(uri) else {
            return json!([]);
        };
        let mut out = Vec::new();
        for d in &doc.analysis.index.defs {
            let Some(s) = d.span else { continue };
            let kind = match d.kind {
                SymKind::Function => 12,
                SymKind::Global => 13,
                _ => continue,
            };
            out.push(json!({
                "name": d.name, "kind": kind, "detail": d.detail,
                "range": lsp_range(&doc.text, s), "selectionRange": lsp_range(&doc.text, s),
            }));
        }
        if let Some(p) = &doc.analysis.program {
            for e in &p.entry {
                if let EntryItem::Main(s) = e {
                    let r = lsp_range(&doc.text, Span::new(s.line, s.col, 6));
                    out.push(
                        json!({ "name": "--main", "kind": 2, "range": r, "selectionRange": r }),
                    );
                }
            }
        }
        json!(out)
    }

    fn handle(&mut self, msg: Value) {
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let id = msg.get("id").cloned();
        let params = msg["params"].clone();
        let Some(id) = id else {
            // Notifications.
            match method.as_str() {
                "textDocument/didOpen" => {
                    let uri = params["textDocument"]["uri"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    let text = params["textDocument"]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    self.update(&uri, text);
                }
                "textDocument/didChange" => {
                    let uri = params["textDocument"]["uri"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    // Full sync: the last change holds the whole text.
                    if let Some(text) = params["contentChanges"]
                        .as_array()
                        .and_then(|c| c.last())
                        .and_then(|c| c["text"].as_str())
                    {
                        self.update(&uri, text.to_string());
                    }
                }
                "textDocument/didClose" => {
                    let uri = params["textDocument"]["uri"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    self.docs.remove(&uri);
                    self.notify(
                        "textDocument/publishDiagnostics",
                        json!({ "uri": uri, "diagnostics": [] }),
                    );
                }
                "exit" => std::process::exit(if self.shutdown { 0 } else { 1 }),
                _ => {}
            }
            return;
        };
        if msg.get("method").is_none() {
            return; // a response to something we never send
        }
        let result = match method.as_str() {
            "initialize" => json!({
                "capabilities": {
                    "positionEncoding": "utf-16",
                    "textDocumentSync": { "openClose": true, "change": 1 },
                    "hoverProvider": true,
                    "definitionProvider": true,
                    "referencesProvider": true,
                    "documentHighlightProvider": true,
                    "documentSymbolProvider": true,
                    "documentFormattingProvider": true,
                    "renameProvider": { "prepareProvider": true },
                    "completionProvider": { "triggerCharacters": [".", "-"] },
                },
                "serverInfo": { "name": "runxc", "version": crate::VERSION },
            }),
            "shutdown" => {
                self.shutdown = true;
                Value::Null
            }
            "textDocument/hover" => match self.def_at(&params) {
                Some((doc, d)) => {
                    let (line, col) = from_lsp(&doc.text, &params["position"]);
                    let span = doc.analysis.index.span_at(line, col);
                    let mut h = json!({ "contents": { "kind": "markdown", "value": hover_text(&doc.analysis.index.defs[d]) } });
                    if let Some(s) = span {
                        h["range"] = lsp_range(&doc.text, s);
                    }
                    h
                }
                None => self.keyword_hover(&params),
            },
            "textDocument/definition" => match self.def_at(&params) {
                Some((doc, d)) => match doc.analysis.index.defs[d].span {
                    Some(s) => {
                        json!({ "uri": params["textDocument"]["uri"], "range": lsp_range(&doc.text, s) })
                    }
                    None => Value::Null,
                },
                None => Value::Null,
            },
            "textDocument/references" => match self.def_at(&params) {
                Some((doc, d)) => {
                    let decl = params["context"]["includeDeclaration"]
                        .as_bool()
                        .unwrap_or(true);
                    let uri = &params["textDocument"]["uri"];
                    json!(
                        Self::occurrences(doc, d, decl)
                            .into_iter()
                            .map(|s| json!({ "uri": uri, "range": lsp_range(&doc.text, s) }))
                            .collect::<Vec<_>>()
                    )
                }
                None => json!([]),
            },
            "textDocument/documentHighlight" => match self.def_at(&params) {
                Some((doc, d)) => {
                    let def_span = doc.analysis.index.defs[d].span;
                    json!(Self::occurrences(doc, d, true)
                        .into_iter()
                        .map(|s| json!({ "range": lsp_range(&doc.text, s), "kind": if Some(s) == def_span { 3 } else { 2 } }))
                        .collect::<Vec<_>>())
                }
                None => json!([]),
            },
            "textDocument/prepareRename" => match self.def_at(&params) {
                Some((doc, d)) if doc.analysis.index.defs[d].span.is_some() => {
                    let (line, col) = from_lsp(&doc.text, &params["position"]);
                    match doc.analysis.index.span_at(line, col) {
                        Some(s) => lsp_range(&doc.text, s),
                        None => Value::Null,
                    }
                }
                _ => Value::Null,
            },
            "textDocument/rename" => {
                let new = params["newName"].as_str().unwrap_or("").to_string();
                if !is_ident(&new) || RESERVED_NAMES.contains(&new.as_str()) {
                    self.error(&id, -32602, &format!("`{new}` is not a valid runX name"));
                    return;
                }
                match self.def_at(&params) {
                    Some((doc, d)) if doc.analysis.index.defs[d].span.is_some() => {
                        let edits: Vec<Value> = Self::occurrences(doc, d, true)
                            .into_iter()
                            .map(|s| json!({ "range": lsp_range(&doc.text, s), "newText": new }))
                            .collect();
                        let uri = params["textDocument"]["uri"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        json!({ "changes": { uri: edits } })
                    }
                    _ => {
                        self.error(
                            &id,
                            -32602,
                            "only names defined in this file can be renamed",
                        );
                        return;
                    }
                }
            }
            "textDocument/completion" => self.completion(&params),
            "textDocument/documentSymbol" => {
                let uri = params["textDocument"]["uri"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                self.symbols(&uri)
            }
            "textDocument/formatting" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                let Some(doc) = self.docs.get(uri) else {
                    self.reply(&id, json!([]));
                    return;
                };
                match crate::fmt::format_source(&doc.text) {
                    Ok(f) if f == doc.text => json!([]),
                    Ok(f) => {
                        let lines = doc.text.split('\n').count() as u32;
                        json!([{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": lines, "character": 0 } }, "newText": f }])
                    }
                    Err(e) => {
                        self.error(&id, -32603, &e);
                        return;
                    }
                }
            }
            _ => {
                self.error(&id, -32601, &format!("method `{method}` is not supported"));
                return;
            }
        };
        self.reply(&id, result);
    }

    fn keyword_hover(&self, params: &Value) -> Value {
        let Some(doc) = params["textDocument"]["uri"]
            .as_str()
            .and_then(|u| self.docs.get(u))
        else {
            return Value::Null;
        };
        let (line, col) = from_lsp(&doc.text, &params["position"]);
        let text = pos::line_text(&doc.text, line);
        let chars: Vec<char> = text.chars().collect();
        let i = (col as usize).saturating_sub(1);
        if i >= chars.len() {
            return Value::Null;
        }
        let word_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        let mut a = i;
        while a > 0 && word_char(chars[a - 1]) {
            a -= 1;
        }
        let mut b = i;
        while b < chars.len() && word_char(chars[b]) {
            b += 1;
        }
        let word: String = chars[a..b].iter().collect();
        let doc_of = KEYWORDS
            .iter()
            .chain(TYPES)
            .chain(DIRECTIVES)
            .find(|(k, _)| *k == word || k.split(' ').next() == Some(&word))
            .map(|(_, d)| *d);
        match doc_of {
            Some(d) => {
                json!({ "contents": { "kind": "markdown", "value": format!("`{word}` — {d}") } })
            }
            None => Value::Null,
        }
    }
}

/// Serve LSP on stdin / stdout until `exit`.
pub fn run() -> i32 {
    let stdin = std::io::stdin();
    let mut r = BufReader::new(stdin.lock());
    let mut s = Server {
        docs: HashMap::new(),
        out: Box::new(std::io::stdout()),
        shutdown: false,
    };
    loop {
        match rpc::read_message(&mut r) {
            Ok(Some(m)) => s.handle(m),
            Ok(None) => return if s.shutdown { 0 } else { 1 },
            Err(e) => {
                eprintln!("runxc lsp: {e}");
                return 1;
            }
        }
    }
}
