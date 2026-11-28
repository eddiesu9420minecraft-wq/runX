//! `runxc dap`: a real debugging session over stdio — breakpoint hit, stack,
//! variables, watch expressions, step over / into / out, program output, exit code.
//!
//! Windows x64 uses runxc's native engine (PDB through dbghelp). Linux / macOS
//! forward to lldb-dap or gdb; when neither is installed the test says so and
//! returns (it never reports a debugger result it did not get).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

const SRC: &str = "--init using io
--init using string

int calls = 0

square(int x) -> int {
    int y = x * x
    calls += 1
    return y
}

fib(int n) -> int {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

--main
    string label = \"結果\"
    int a = 7
    int b = square(a)
    int f = fib(10)
    io.print(label)
    io.print(b + f)
--end
";

struct Dap {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    seq: i64,
    output: String,
    pending: Vec<Value>,
}

impl Dap {
    fn start() -> Dap {
        let mut child = Command::new(RUNXC)
            .arg("dap")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if out.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let l = line.trim();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(v) = l.strip_prefix("Content-Length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut buf = vec![0; len];
                out.read_exact(&mut buf).unwrap();
                if tx.send(serde_json::from_slice(&buf).unwrap()).is_err() {
                    return;
                }
            }
        });
        Dap {
            child,
            stdin,
            rx,
            seq: 0,
            output: String::new(),
            pending: Vec::new(),
        }
    }

    /// The adapter must exit after `disconnect` (within 20 s).
    fn finish(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "runxc dap exited with {status}");
                return;
            }
            if std::time::Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("runxc dap did not exit after disconnect");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn next_msg(&mut self) -> Value {
        let m = self
            .rx
            .recv_timeout(Duration::from_secs(60))
            .expect("no message from runxc dap within 60 s");
        if m["event"] == "output" && m["body"]["category"] == "stdout" {
            self.output
                .push_str(m["body"]["output"].as_str().unwrap_or(""));
        }
        m
    }

    fn send(&mut self, command: &str, arguments: Value) -> i64 {
        self.seq += 1;
        let body = serde_json::to_vec(&json!({
            "seq": self.seq, "type": "request", "command": command, "arguments": arguments
        }))
        .unwrap();
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.stdin.write_all(&body).unwrap();
        self.stdin.flush().unwrap();
        self.seq
    }

    fn request(&mut self, command: &str, arguments: Value) -> Value {
        let s = self.send(command, arguments);
        loop {
            let m = self.next_msg();
            if m["type"] == "response" && m["request_seq"] == s {
                assert_eq!(m["success"], true, "{command} failed: {m}");
                return m["body"].clone();
            }
            if m["type"] == "event" && m["event"] != "output" {
                self.pending.push(m);
            }
        }
    }

    fn event(&mut self, names: &[&str]) -> Value {
        if let Some(i) = self
            .pending
            .iter()
            .position(|e| names.contains(&e["event"].as_str().unwrap_or("")))
        {
            return self.pending.remove(i);
        }
        loop {
            let m = self.next_msg();
            if m["type"] == "event" && names.contains(&m["event"].as_str().unwrap_or("")) {
                return m;
            }
        }
    }

    /// (frame names, top line) after a stop.
    fn top(&mut self, thread: &Value) -> (Vec<String>, u64, i64) {
        let st = self.request(
            "stackTrace",
            json!({ "threadId": thread, "startFrame": 0, "levels": 20 }),
        );
        let frames = st["stackFrames"].as_array().unwrap();
        let names = frames
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_string())
            .collect();
        (
            names,
            frames[0]["line"].as_u64().unwrap(),
            frames[0]["id"].as_i64().unwrap(),
        )
    }

    fn locals(&mut self, frame: i64) -> Vec<(String, String)> {
        // Every scope except registers (gdb separates "Arguments" and "Locals").
        let sc = self.request("scopes", json!({ "frameId": frame }));
        let refs: Vec<Value> = sc["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| {
                !s["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains("regist")
            })
            .map(|s| s["variablesReference"].clone())
            .collect();
        let mut out = Vec::new();
        for r in refs {
            let v = self.request("variables", json!({ "variablesReference": r }));
            for x in v["variables"].as_array().unwrap() {
                out.push((
                    x["name"].as_str().unwrap().to_string(),
                    x["value"].as_str().unwrap().to_string(),
                ));
            }
        }
        out
    }
}

fn backend_available() -> bool {
    let found = backend_found();
    if !found && std::env::var_os("RUNX_REQUIRE_DEBUGGER").is_some() {
        panic!("RUNX_REQUIRE_DEBUGGER is set, but no debugger backend was found");
    }
    found
}

fn backend_found() -> bool {
    if cfg!(all(windows, target_arch = "x86_64"))
        || std::env::var_os("RUNX_DAP_BACKEND").is_some_and(|v| !v.is_empty())
    {
        return true;
    }
    let found = |n: &str| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .any(|d| d.join(n).is_file())
    };
    found("lldb-dap")
        || found("lldb-vscode")
        || found("gdb")
        || (cfg!(target_os = "macos")
            && Command::new("xcrun")
                .args(["-f", "lldb-dap"])
                .output()
                .is_ok_and(|o| o.status.success()))
}

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("dap")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.rux"), SRC).unwrap();
    std::fs::write(
        dir.join("runx.toml"),
        "[project]\nname = \"dbg\"\n\n[build]\noptimization = 2\n",
    )
    .unwrap();
    runx::absolute_path(&dir)
}

fn has(vars: &[(String, String)], name: &str, value: &str) -> bool {
    vars.iter().any(|(n, v)| n == name && v == value)
}

#[test]
fn breakpoint_stack_variables_steps_and_exit() {
    if !backend_available() {
        eprintln!("SKIPPED: no debugger backend (lldb-dap or gdb) on this machine");
        return;
    }
    let dir = project("session");
    let src = dir.join("main.rux");
    let mut d = Dap::start();
    let caps = d.request("initialize", json!({ "adapterID": "runx", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path" }));
    assert_eq!(caps["supportsConfigurationDoneRequest"], true, "{caps}");
    d.request(
        "launch",
        json!({ "program": dir.to_string_lossy(), "stopOnEntry": false }),
    );
    d.event(&["initialized"]);
    // Line 7: `int y = x * x` in square; line 23: `int f = fib(10)`.
    let bps = d.request(
        "setBreakpoints",
        json!({ "source": { "path": src.to_string_lossy() }, "breakpoints": [{ "line": 7 }, { "line": 23 }] }),
    );
    assert_eq!(bps["breakpoints"][0]["verified"], true, "{bps}");
    assert_eq!(bps["breakpoints"][0]["line"], 7, "{bps}");
    d.request("configurationDone", json!({}));

    // 1. Breakpoint in `square`, called from `--main` with a = 7.
    let ev = d.event(&["stopped"]);
    assert_eq!(ev["body"]["reason"], "breakpoint", "{ev}");
    let thread = ev["body"]["threadId"].clone();
    let (names, line, frame) = d.top(&thread);
    assert_eq!(line, 7);
    assert_eq!(names[0], "square", "{names:?}");
    assert!(names[1].contains("main"), "{names:?}");
    let vars = d.locals(frame);
    assert!(has(&vars, "x", "7"), "{vars:?}");
    // Watch expression evaluated with the program's semantics.
    let e = d.request(
        "evaluate",
        json!({ "expression": "x * 3 + 1", "frameId": frame, "context": "watch" }),
    );
    assert_eq!(e["result"], "22", "{e}");

    // 2. Step over: line 8, y now 49.
    d.request("next", json!({ "threadId": thread }));
    assert_eq!(d.event(&["stopped"])["body"]["reason"], "step");
    let (_, line, frame) = d.top(&thread);
    assert_eq!(line, 8);
    assert!(has(&d.locals(frame), "y", "49"));

    // 3. Step out: back in `--main` on line 22.
    d.request("stepOut", json!({ "threadId": thread }));
    d.event(&["stopped"]);
    let (names, line, _) = d.top(&thread);
    assert!(names[0].contains("main"), "{names:?}");
    assert_eq!(line, 22);

    // 4. Continue to line 23, then step into `fib` (lands after its prologue, n = 10).
    d.request("continue", json!({ "threadId": thread }));
    let ev = d.event(&["stopped"]);
    assert_eq!(ev["body"]["reason"], "breakpoint", "{ev}");
    assert_eq!(d.top(&thread).1, 23);
    d.request("stepIn", json!({ "threadId": thread }));
    d.event(&["stopped"]);
    let (names, line, frame) = d.top(&thread);
    assert_eq!(names[0], "fib", "{names:?}");
    assert_eq!(line, 13);
    assert!(has(&d.locals(frame), "n", "10"));

    // 5. Run to the end: output and exit code.
    d.request(
        "setBreakpoints",
        json!({ "source": { "path": src.to_string_lossy() }, "breakpoints": [] }),
    );
    d.request("continue", json!({ "threadId": thread }));
    let ev = d.event(&["exited"]);
    assert_eq!(ev["body"]["exitCode"], 0, "{ev}");
    d.event(&["terminated"]);
    // Give the last output event a moment (it can follow `exited` with a proxy).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !d.output.contains("104") && std::time::Instant::now() < deadline {
        if let Ok(m) = d.rx.recv_timeout(Duration::from_millis(200))
            && m["event"] == "output"
            && m["body"]["category"] == "stdout"
        {
            d.output
                .push_str(m["body"]["output"].as_str().unwrap_or(""));
        }
    }
    let out = d.output.replace("\r\n", "\n");
    assert!(out.contains("結果\n104\n"), "program output: {out:?}");
    let _ = d.request("disconnect", json!({}));
    d.finish();
}

#[test]
fn build_errors_fail_the_launch() {
    if !backend_available() {
        eprintln!("SKIPPED: no debugger backend on this machine");
        return;
    }
    let dir = project("broken");
    std::fs::write(dir.join("main.rux"), "--main\n    int x = true\n--end\n").unwrap();
    let mut d = Dap::start();
    d.request(
        "initialize",
        json!({ "adapterID": "runx", "pathFormat": "path" }),
    );
    let s = d.send("launch", json!({ "program": dir.to_string_lossy() }));
    let mut console = String::new();
    loop {
        let m = d.next_msg();
        if m["event"] == "output" {
            console.push_str(m["body"]["output"].as_str().unwrap_or(""));
        }
        if m["type"] == "response" && m["request_seq"] == s {
            assert_eq!(m["success"], false, "{m}");
            assert!(
                m["message"].as_str().unwrap().contains("build failed"),
                "{m}"
            );
            break;
        }
    }
    assert!(
        console.contains("E0206"),
        "compiler messages reach the Debug Console: {console}"
    );
    let _ = d.send("disconnect", json!({}));
    d.finish();
}
