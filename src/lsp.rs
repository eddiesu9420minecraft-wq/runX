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
    uri: String,
    text: String,
    analysis: Analysis,
}

/// `file:///D:/a%20b/x.rux` → `D:\a b\x.rux` (or `/home/x.rux`).
pub fn uri_to_path(uri: &str) -> Option<std::path::PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::new();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16)
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    let s = String::from_utf8(bytes).ok()?;
    // Windows: `/D:/x` → `D:/x`
    let s = match s.as_bytes() {
        [b'/', d, b':', ..] if d.is_ascii_alphabetic() => s[1..].to_string(),
        _ => s,
    };
    Some(std::path::PathBuf::from(if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }))
}

/// The URI of `p` written the way the client writes `sample`: VS Code / Monaco send
/// Windows paths as `file:///d%3A/...` (lower-case drive, encoded colon) and match
/// URIs as strings, so a URI runxc makes up for another file (a module) must use
/// the same spelling.
pub fn uri_like(p: &std::path::Path, sample: &str) -> String {
    let base = path_to_uri(p);
    let (Some(rest), Some(ours)) = (
        sample.strip_prefix("file:///"),
        base.strip_prefix("file:///"),
    ) else {
        return base;
    };
    let (b, o) = (rest.as_bytes(), ours.as_bytes());
    if !(b.len() > 1
        && b[0].is_ascii_alphabetic()
        && o.len() > 2
        && o[0].is_ascii_alphabetic()
        && o[1] == b':')
    {
        return base;
    }
    let drive = if b[0].is_ascii_lowercase() {
        o[0].to_ascii_lowercase() as char
    } else {
        o[0].to_ascii_uppercase() as char
    };
    let colon = match rest.get(1..4) {
        Some(c) if c.eq_ignore_ascii_case("%3a") => c,
        _ => ":",
    };
    format!("file:///{drive}{colon}{}", &ours[2..])
}

/// The `file://` URI of a path (UTF-8 and reserved characters percent-encoded).
pub fn path_to_uri(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = if s.starts_with('/') {
        s
    } else {
        format!("/{s}")
    };
    let mut out = String::from("file://");
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
    ("const", "const <type> <name> = <constant expression>"),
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
        SymKind::Constant => "constant",
        SymKind::Struct => "struct",
        SymKind::Param => "parameter",
        SymKind::Local => "local variable",
        SymKind::LoopVar => "loop variable (read-only)",
        SymKind::Library => "library",
        SymKind::Builtin => "standard library function",
    }
}

fn hover_text(d: &SymDef) -> String {
    let code = match d.kind {
        SymKind::Function | SymKind::Builtin | SymKind::Library | SymKind::Struct => {
            d.detail.clone()
        }
        SymKind::Constant if d.detail.starts_with("const") => d.detail.clone(),
        SymKind::Constant => format!("const {} {}", d.detail, d.name),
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
    "break", "continue", "true", "false", "io", "shell", "const",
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
        let path = uri_to_path(uri).unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_default()
                .join("untitled.rux")
        });
        // Imported modules: an open (possibly unsaved) document wins over the disk.
        let open: HashMap<std::path::PathBuf, String> = self
            .docs
            .values()
            .filter_map(|d| Some((crate::absolute_path(&uri_to_path(&d.uri)?), d.text.clone())))
            .collect();
        let read = |p: &std::path::Path| match open.get(p) {
            Some(t) => Ok(t.clone()),
            None => std::fs::read_to_string(p),
        };
        let analysis = crate::analyze_path(&path, &text, &read);
        // Diagnostics of each file go to that file's URI.
        let mut by_file: std::collections::BTreeMap<u16, Vec<Value>> = Default::default();
        by_file.insert(0, Vec::new());
        for d in &analysis.diagnostics {
            let t = if d.span.file == 0 {
                text.as_str()
            } else {
                analysis.sources.text(d.span.file)
            };
            by_file
                .entry(d.span.file)
                .or_default()
                .push(diagnostic_json(t, d));
        }
        let mut notes = Vec::new();
        for (f, diags) in by_file {
            let u = if f == 0 {
                uri.to_string()
            } else {
                match analysis.sources.path(f) {
                    Some(p) => uri_like(p, uri),
                    None => continue,
                }
            };
            notes.push(json!({ "uri": u, "diagnostics": diags }));
        }
        self.docs.insert(
            uri.to_string(),
            Doc {
                uri: uri.to_string(),
                text,
                analysis,
            },
        );
        for n in notes {
            self.notify("textDocument/publishDiagnostics", n);
        }
    }

    /// A span as an LSP Location (in whichever file it belongs to).
    fn location(doc: &Doc, s: Span) -> Value {
        if s.file == 0 {
            json!({ "uri": doc.uri, "range": lsp_range(&doc.text, s) })
        } else {
            let uri = doc
                .analysis
                .sources
                .path(s.file)
                .map(|p| uri_like(p, &doc.uri))
                .unwrap_or_default();
            json!({ "uri": uri, "range": lsp_range(doc.analysis.sources.text(s.file), s) })
        }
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
            // `util.`: the functions, constants and globals of an imported module.
            if let Some(file) = Self::module_file(doc, &lib) {
                for d in &doc.analysis.index.defs {
                    if d.span.is_some_and(|s| s.file == file) && d.container.is_empty() {
                        let kind = match d.kind {
                            SymKind::Function => 3,
                            SymKind::Constant => 21,
                            SymKind::Global => 6,
                            _ => continue,
                        };
                        items.push(item(&d.name, kind, &d.detail));
                    }
                }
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
        if let Some(p) = &doc.analysis.program {
            for init in p.inits.iter().filter(|i| i.path.is_some()) {
                items.push(item(
                    &init.library.name,
                    9,
                    &format!("module {}", init.path.as_deref().unwrap_or("")),
                ));
            }
        }
        for d in &doc.analysis.index.defs {
            let Some(span) = d.span.filter(|s| s.file == 0) else {
                continue;
            };
            match d.kind {
                SymKind::Function => items.push(item(&d.name, 3, &d.detail)),
                SymKind::Global => items.push(item(&d.name, 6, &format!("{} (global)", d.detail))),
                SymKind::Constant if d.container.is_empty() => {
                    items.push(item(&d.name, 21, &d.detail))
                }
                SymKind::Param | SymKind::Local | SymKind::LoopVar | SymKind::Constant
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

    /// Source file index of module `alias` imported by the document.
    fn module_file(doc: &Doc, alias: &str) -> Option<u16> {
        let p = doc.analysis.program.as_ref()?;
        let init = p
            .inits
            .iter()
            .find(|i| i.path.is_some() && i.library.name == alias)?;
        let base = doc.analysis.sources.path(0)?.parent()?.to_path_buf();
        let target = crate::absolute_path(&base.join(init.path.as_deref()?));
        let idx = doc
            .analysis
            .sources
            .files
            .iter()
            .position(|(p, _)| *p == target)?;
        Some(idx as u16)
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
            let Some(s) = d.span.filter(|s| s.file == 0) else {
                continue;
            };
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
                    Some(s) => Self::location(doc, s),
                    None => Value::Null,
                },
                None => Value::Null,
            },
            "textDocument/references" => match self.def_at(&params) {
                Some((doc, d)) => {
                    let decl = params["context"]["includeDeclaration"]
                        .as_bool()
                        .unwrap_or(true);
                    json!(
                        Self::occurrences(doc, d, decl)
                            .into_iter()
                            .map(|s| Self::location(doc, s))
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
                        .filter(|s| s.file == 0)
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
                        // Edits grouped by file (a module's name is renamed in the
                        // module and in every file that uses it).
                        let mut changes = serde_json::Map::new();
                        for s in Self::occurrences(doc, d, true) {
                            let loc = Self::location(doc, s);
                            let u = loc["uri"].as_str().unwrap_or("").to_string();
                            let entry = changes.entry(u).or_insert_with(|| json!([]));
                            entry
                                .as_array_mut()
                                .unwrap()
                                .push(json!({ "range": loc["range"], "newText": new }));
                        }
                        json!({ "changes": changes })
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

#[cfg(test)]
mod uri_tests {
    use super::*;

    #[test]
    fn module_uris_follow_the_client_spelling() {
        if cfg!(windows) {
            let p = std::path::Path::new(r"D:\a b\util.rux");
            assert_eq!(
                uri_like(p, "file:///d%3A/x/main.rux"),
                "file:///d%3A/a%20b/util.rux"
            );
            assert_eq!(
                uri_like(p, "file:///D:/x/main.rux"),
                "file:///D:/a%20b/util.rux"
            );
            assert_eq!(
                uri_like(p, "file:///c%3a/x/main.rux"),
                "file:///d%3a/a%20b/util.rux"
            );
            assert_eq!(
                uri_to_path(&uri_like(p, "file:///d%3A/m.rux")).unwrap(),
                std::path::PathBuf::from(r"d:\a b\util.rux")
            );
        } else {
            let p = std::path::Path::new("/a b/util.rux");
            assert_eq!(uri_like(p, "file:///x/main.rux"), "file:///a%20b/util.rux");
        }
    }
}
