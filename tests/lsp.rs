//! `runxc lsp`: drive the real server over stdio, like an editor does.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: i64,
    /// Notifications received while waiting for responses.
    notes: Vec<Value>,
}

impl Client {
    fn start() -> Client {
        let mut child = Command::new(RUNXC)
            .args(["lsp", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Client {
            child,
            stdin,
            stdout,
            id: 0,
            notes: Vec::new(),
        }
    }

    fn write(&mut self, v: &Value) {
        let body = serde_json::to_vec(v).unwrap();
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.stdin.write_all(&body).unwrap();
        self.stdin.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let mut len = 0;
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed"
            );
            let l = line.trim();
            if l.is_empty() {
                break;
            }
            if let Some(v) = l.strip_prefix("Content-Length:") {
                len = v.trim().parse().unwrap();
            }
        }
        let mut buf = vec![0; len];
        self.stdout.read_exact(&mut buf).unwrap();
        serde_json::from_slice(&buf).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let m = self.read();
            if m["id"] == id {
                return m;
            }
            self.notes.push(m);
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn diagnostics(&mut self, uri: &str) -> Vec<Value> {
        loop {
            if let Some(i) = self.notes.iter().position(|n| {
                n["method"] == "textDocument/publishDiagnostics" && n["params"]["uri"] == uri
            }) {
                let n = self.notes.remove(i);
                return n["params"]["diagnostics"].as_array().unwrap().clone();
            }
            let m = self.read();
            self.notes.push(m);
        }
    }

    fn open(&mut self, uri: &str, text: &str) -> Vec<Value> {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": "runx", "version": 1, "text": text } }),
        );
        self.diagnostics(uri)
    }

    fn at(&mut self, method: &str, uri: &str, line: u32, ch: u32) -> Value {
        self.request(
            method,
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": ch },
                    "context": { "includeDeclaration": true } }),
        )["result"]
            .clone()
    }

    fn finish(mut self) {
        let r = self.request("shutdown", Value::Null);
        assert!(r["result"].is_null());
        self.notify("exit", Value::Null);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
    }
}

const URI: &str = "file:///project/main.rux";

const SRC: &str = "--init using io
--init using string

int total = 0

add(int a, int b) -> int {
    int sum = a + b
    return sum
}

--main
    string 名字 = \"世界\"
    int x = add(1, 2)
    total += x
    io.print(string.len(名字) + x)
--end
";

fn initialize(c: &mut Client) -> Value {
    let r = c.request(
        "initialize",
        json!({ "processId": null, "rootUri": null, "capabilities": {} }),
    );
    c.notify("initialized", json!({}));
    r
}

#[test]
fn capabilities_and_clean_file() {
    let mut c = Client::start();
    let r = initialize(&mut c);
    let caps = &r["result"]["capabilities"];
    for k in [
        "hoverProvider",
        "definitionProvider",
        "referencesProvider",
        "documentFormattingProvider",
        "documentSymbolProvider",
    ] {
        assert_eq!(caps[k], true, "{k}: {caps}");
    }
    assert_eq!(caps["completionProvider"]["triggerCharacters"][0], ".");
    assert_eq!(r["result"]["serverInfo"]["name"], "runxc");
    assert_eq!(c.open(URI, SRC), Vec::<Value>::new());
    c.finish();
}

#[test]
fn diagnostics_match_the_compiler() {
    let mut c = Client::start();
    initialize(&mut c);
    // A type error and an unknown variable on lines 3 and 4 (0-based: 2, 3).
    let src = "--init using io\n--main\n    bool ok = 1\n    io.print(missing)\n--end\n";
    let d = c.open(URI, src);
    let codes: Vec<&str> = d.iter().map(|x| x["code"].as_str().unwrap()).collect();
    assert_eq!(codes, ["E0206", "E0207"], "{d:?}");
    assert_eq!(
        d[0]["range"]["start"],
        json!({ "line": 2, "character": 14 })
    );
    assert_eq!(
        d[1]["range"]["start"],
        json!({ "line": 3, "character": 13 })
    );
    assert_eq!(d[0]["severity"], 1);
    assert_eq!(d[0]["source"], "runxc");
    // Fix it: the diagnostics go away.
    c.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI, "version": 2 },
                "contentChanges": [{ "text": "--init using io\n--main\n    bool ok = true\n    io.print(ok)\n--end\n" }] }),
    );
    assert!(c.diagnostics(URI).is_empty());
    // A parse error is reported (not a cascade of type errors).
    c.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI, "version": 3 },
                "contentChanges": [{ "text": "--main\n    if true\n        x = 1\n--end\n" }] }),
    );
    let d = c.diagnostics(URI);
    assert_eq!(d[0]["code"], "E0101", "{d:?}");
    c.finish();
}

#[test]
fn hover_definition_references_rename() {
    let mut c = Client::start();
    initialize(&mut c);
    c.open(URI, SRC);
    // Hover `add` in `add(1, 2)` (line 12, 0-based; `    int x = add` → char 12).
    let h = c.at("textDocument/hover", URI, 12, 13);
    let v = h["contents"]["value"].as_str().unwrap();
    assert!(v.contains("add(int a, int b) -> int"), "{v}");
    // Hover the Unicode variable: UTF-16 positions after a CJK name.
    let h = c.at("textDocument/hover", URI, 14, 25);
    let v = h["contents"]["value"].as_str().unwrap();
    assert!(v.contains("string 名字") && v.contains("--main"), "{v}");
    // Hover a library function.
    let h = c.at("textDocument/hover", URI, 14, 8);
    assert!(
        h["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("io.print"),
        "{h}"
    );
    // Go to definition of `sum` in `return sum` → line 6 `int sum`.
    let d = c.at("textDocument/definition", URI, 7, 12);
    assert_eq!(
        d["range"]["start"],
        json!({ "line": 6, "character": 8 }),
        "{d}"
    );
    // References of the global `total`: declaration + `total += x`.
    let r = c.at("textDocument/references", URI, 3, 5);
    let lines: Vec<u64> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["range"]["start"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(lines, [3, 13], "{r}");
    // Rename parameter `a` → `left`: declaration and use.
    let r = c.request(
        "textDocument/rename",
        json!({ "textDocument": { "uri": URI }, "position": { "line": 5, "character": 8 }, "newName": "left" }),
    );
    let edits = r["result"]["changes"][URI].as_array().unwrap().clone();
    assert_eq!(edits.len(), 2, "{r}");
    assert!(edits.iter().all(|e| e["newText"] == "left"));
    // A keyword is not a valid new name.
    let r = c.request(
        "textDocument/rename",
        json!({ "textDocument": { "uri": URI }, "position": { "line": 5, "character": 8 }, "newName": "while" }),
    );
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not a valid"),
        "{r}"
    );
    c.finish();
}

#[test]
fn completion_symbols_and_formatting() {
    let mut c = Client::start();
    initialize(&mut c);
    c.open(URI, SRC);
    // After `io.`
    let src2 = SRC.replace("    total += x\n", "    total += x\n    io.\n");
    c.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI, "version": 2 }, "contentChanges": [{ "text": src2 }] }),
    );
    c.diagnostics(URI);
    let r = c.at("textDocument/completion", URI, 14, 7);
    let labels: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["print", "write"], "{r}");
    // In `add`: its parameters and locals, not `--main`'s.
    let r = c.at("textDocument/completion", URI, 7, 4);
    let labels: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    for want in ["a", "b", "sum", "add", "total", "while", "int", "io"] {
        assert!(labels.contains(&want), "missing {want}: {labels:?}");
    }
    assert!(!labels.contains(&"x"), "{labels:?}");
    // Document symbols.
    let s = c.request(
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": URI } }),
    )["result"]
        .clone();
    let names: Vec<&str> = s
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["add", "total", "--main"], "{s}");
    // Formatting.
    let messy = "--init using io\n--main\nint x=1+2\n   io.print(x)\n--end\n";
    c.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI, "version": 3 }, "contentChanges": [{ "text": messy }] }),
    );
    c.diagnostics(URI);
    let f = c.request(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": URI }, "options": { "tabSize": 4, "insertSpaces": true } }),
    )["result"]
        .clone();
    assert_eq!(
        f[0]["newText"],
        "--init using io\n--main\n    int x = 1 + 2\n    io.print(x)\n--end\n"
    );
    c.finish();
}

#[test]
fn modules_definition_completion_and_module_diagnostics() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("lsp-modules");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = runx::absolute_path(&dir);
    std::fs::write(
        dir.join("util.rux"),
        "const int SCALE = 10\n\nadd(int a, int b) -> int {\n    return a + b\n}\n",
    )
    .unwrap();
    let main_path = dir.join("main.rux");
    let uri = runx::lsp::path_to_uri(&main_path);
    let util_uri = runx::lsp::path_to_uri(&dir.join("util.rux"));
    let src = "--init using io\n--init using \"util.rux\"\n--main\n    io.print(util.add(1, util.SCALE))\n--end\n";
    let mut c = Client::start();
    initialize(&mut c);
    assert!(c.open(&uri, src).is_empty());
    // `add` in `util.add(` → util.rux line 2 (0-based).
    let d = c.at("textDocument/definition", &uri, 3, 19);
    assert_eq!(d["uri"], util_uri, "{d}");
    assert_eq!(d["range"]["start"]["line"], 2, "{d}");
    // Hover shows the module-qualified signature.
    let h = c.at("textDocument/hover", &uri, 3, 19);
    assert!(
        h["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("add(int a, int b) -> int"),
        "{h}"
    );
    // Completion after `util.`.
    let src2 = "--init using io\n--init using \"util.rux\"\n--main\n    io.print(util.)\n--end\n";
    c.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": src2 }] }),
    );
    c.diagnostics(&uri);
    let r = c.at("textDocument/completion", &uri, 3, 18);
    let labels: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(
        labels.contains(&"add") && labels.contains(&"SCALE"),
        "{labels:?}"
    );
    // An error inside the module is published for the module's URI.
    std::fs::write(
        dir.join("util.rux"),
        "add(int a, int b) -> int {\n    return a + true\n}\n",
    )
    .unwrap();
    let src3 = "--init using \"util.rux\"\n--main\n    int x = util.add(1, 2)\n--end\n";
    c.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": uri, "version": 3 }, "contentChanges": [{ "text": src3 }] }),
    );
    assert!(c.diagnostics(&uri).is_empty());
    let m = c.diagnostics(&util_uri);
    assert_eq!(m[0]["code"], "E0211", "{m:?}");
    assert_eq!(m[0]["range"]["start"]["line"], 1);
    c.finish();
}
