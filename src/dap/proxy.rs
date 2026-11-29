//! Forward DAP to `lldb-dap` / `gdb --interpreter=dap` (Linux, macOS).
//!
//! Everything passes through unchanged except `launch`: runxc first builds the
//! program with the debug profile, then forwards `launch` with `program` set to the
//! built executable. Messages from the debugger get fresh sequence numbers (runxc's
//! own `output` events share the stream); `request_seq` values are untouched.
//! Type names the C-oriented debuggers print for runX types are mapped back
//! (`long` → `int`).

use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde_json::{Value, json};

use super::{Out, build_for_debug};
use crate::rpc;

fn fix_types(v: &mut Value) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(t)) = m.get_mut("type")
                && (t == "long" || t == "long long" || t == "int64_t")
            {
                *t = "int".into();
            }
            for (_, x) in m.iter_mut() {
                fix_types(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(fix_types),
        _ => {}
    }
}

pub fn run(out: Out, backend: &Path, args: &[String]) -> i32 {
    let out = Arc::new(out);
    let gdb = backend
        .file_stem()
        .is_some_and(|s| s.to_string_lossy().starts_with("gdb"));
    let mut child = match Command::new(backend)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("cannot start the debugger `{}`: {e}", backend.display());
            let stdin = std::io::stdin();
            let mut r = stdin.lock();
            while let Ok(Some(req)) = rpc::read_message(&mut r) {
                out.fail(&req, &msg);
            }
            return 1;
        }
    };
    let mut to_backend = child.stdin.take().expect("piped stdin");
    let from_backend = child.stdout.take().expect("piped stdout");
    let errs = child.stderr.take().expect("piped stderr");

    let o = out.clone();
    let reader = std::thread::spawn(move || {
        let mut r = BufReader::new(from_backend);
        while let Ok(Some(mut msg)) = rpc::read_message(&mut r) {
            if msg["command"] == "variables" || msg["command"] == "evaluate" {
                fix_types(&mut msg["body"]);
            }
            o.send(msg);
        }
    });
    let o = out.clone();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut e = errs;
        let mut buf = [0u8; 4096];
        while let Ok(n) = e.read(&mut buf) {
            if n == 0 {
                break;
            }
            o.output("console", &String::from_utf8_lossy(&buf[..n]));
        }
    });

    let stdin = std::io::stdin();
    let mut r = stdin.lock();
    while let Ok(Some(mut msg)) = rpc::read_message(&mut r) {
        let is_req = msg["type"] == "request";
        if is_req && msg["command"] == "launch" {
            match build_for_debug(&msg["arguments"], &out) {
                Ok(built) => {
                    let a = &mut msg["arguments"];
                    a["program"] = json!(built.exe.to_string_lossy());
                    a["cwd"] = json!(built.cwd.to_string_lossy());
                    if gdb && a["stopOnEntry"].as_bool() == Some(true) {
                        a["stopAtBeginningOfMainSubprogram"] = json!(true);
                    }
                }
                Err(e) => {
                    out.fail(&msg, &e);
                    continue;
                }
            }
        }
        if rpc::write_message(&mut to_backend, &msg).is_err() {
            if is_req {
                out.fail(&msg, "the debugger exited");
            }
            break;
        }
        let _ = to_backend.flush();
        if is_req && msg["command"] == "disconnect" {
            break;
        }
    }
    // The client is gone: close the debugger's input and give it a moment to exit
    // (it answers `disconnect` first); never wait for it indefinitely.
    drop(to_backend);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    // Deliver what the debugger wrote before it exited, but do not hang if a child
    // process still holds its output pipe open.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !reader.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    0
}
