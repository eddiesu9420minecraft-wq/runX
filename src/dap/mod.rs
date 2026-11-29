//! `runxc dap`: a Debug Adapter Protocol server for runX programs (stdio).
//!
//! The `launch` request takes `program` — a `.rux` file or a project directory
//! (with `runx.toml`) — builds it with the debug profile (opt-level 0, every local in
//! a stack slot, PDB on Windows / DWARF elsewhere) and starts it under a debugger:
//!
//! - **Windows x64**: a native engine on the Win32 debugging API. Symbols, line
//!   tables and locals come from the PDB through the system `dbghelp.dll`.
//! - **Linux / macOS**: the requests are forwarded to `lldb-dap` (LLVM; on macOS
//!   from Xcode) or `gdb --interpreter=dap`, which read the DWARF.
//!
//! Supported: breakpoints (line), continue, next, stepIn, stepOut, pause,
//! threads, stackTrace, scopes (Locals, Globals), variables, evaluate (watch, hover,
//! Debug Console), program output as `output` events, exit code.

pub mod eval;
mod proxy;
#[cfg(windows)]
mod win;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{Value, json};

use crate::project;
use crate::target::Target;

/// Thread-safe writer of DAP messages to stdout.
pub struct Out {
    seq: AtomicI64,
    w: Mutex<Box<dyn Write + Send>>,
}

impl Out {
    pub fn new(w: Box<dyn Write + Send>) -> Out {
        Out {
            seq: AtomicI64::new(1),
            w: Mutex::new(w),
        }
    }

    pub fn next_seq(&self) -> i64 {
        self.seq.fetch_add(1, Ordering::SeqCst)
    }

    pub fn send(&self, mut msg: Value) {
        msg["seq"] = json!(self.next_seq());
        let mut w = self.w.lock().unwrap_or_else(|e| e.into_inner());
        let _ = crate::rpc::write_message(&mut *w, &msg);
    }

    pub fn respond(&self, req: &Value, body: Value) {
        self.send(json!({
            "type": "response",
            "request_seq": req["seq"],
            "success": true,
            "command": req["command"],
            "body": body,
        }));
    }

    pub fn fail(&self, req: &Value, message: &str) {
        self.send(json!({
            "type": "response",
            "request_seq": req["seq"],
            "success": false,
            "command": req["command"],
            "message": message,
            "body": { "error": { "id": 1, "format": message, "showUser": true } },
        }));
    }

    pub fn event(&self, event: &str, body: Value) {
        self.send(json!({ "type": "event", "event": event, "body": body }));
    }

    pub fn output(&self, category: &str, text: &str) {
        self.event("output", json!({ "category": category, "output": text }));
    }
}

/// A program built for debugging.
#[derive(Debug, Clone)]
pub struct Built {
    pub exe: PathBuf,
    /// Working directory for the program.
    pub cwd: PathBuf,
}

/// Build `program` (a `.rux` file or a project directory / `runx.toml`) with the
/// debug profile by running this same `runxc` executable. Compiler messages are
/// forwarded as `console` output.
pub fn build_for_debug(args: &Value, out: &Out) -> Result<Built, String> {
    let program = args["program"]
        .as_str()
        .ok_or("launch: `program` (a .rux file or a project directory) is required")?;
    let program = PathBuf::from(program);
    let me = std::env::current_exe().map_err(|e| format!("cannot find runxc itself: {e}"))?;
    let is_rux = program.extension().is_some_and(|e| e == "rux") && program.is_file();
    let (mut cmd, exe, root) = if is_rux {
        let src = crate::absolute_path(&program);
        let dir = src.parent().map(Path::to_path_buf).unwrap_or_default();
        // A file inside a project builds the project only when it is the entry.
        if let Some(m) = project::find_manifest(&dir)
            && let Ok(p) = project::load(&m)
            && crate::absolute_path(&p.entry) == src
        {
            project_build(&me, &p)
        } else {
            let host = Target::host().ok_or("cannot detect the host platform")?;
            let stem = src
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let exe = dir
                .join("build")
                .join("debug")
                .join(format!("{stem}{}", host.exe_suffix()));
            std::fs::create_dir_all(exe.parent().unwrap())
                .map_err(|e| format!("cannot create the build directory: {e}"))?;
            let mut c = Command::new(&me);
            c.arg(&src).arg("-g").arg("-o").arg(&exe).current_dir(&dir);
            (c, exe, dir)
        }
    } else {
        let manifest = if program.is_dir() {
            program.join(project::MANIFEST)
        } else {
            program.clone()
        };
        if !manifest.is_file() {
            return Err(format!(
                "launch: `{}` is neither a .rux file nor a project with {}",
                program.display(),
                project::MANIFEST
            ));
        }
        let p = project::load(&manifest)?;
        project_build(&me, &p)
    };
    cmd.arg("--no-color").env("NO_COLOR", "1");
    out.output(
        "console",
        &format!("runxc: building {} (debug profile)\n", exe.display()),
    );
    let result = cmd.output().map_err(|e| format!("cannot run runxc: {e}"))?;
    let text = String::from_utf8_lossy(&result.stderr).to_string();
    if !text.is_empty() {
        out.output("console", &text);
    }
    if !result.status.success() {
        return Err("the build failed; see the Debug Console for the compiler messages".into());
    }
    let cwd = args["cwd"].as_str().map(PathBuf::from).unwrap_or(root);
    Ok(Built { exe, cwd })
}

fn project_build(me: &Path, p: &project::Project) -> (Command, PathBuf, PathBuf) {
    let mut c = Command::new(me);
    c.args(["build", "--profile", "debug", "--no-run"])
        .current_dir(&p.root);
    (c, p.debug_output(), p.root.clone())
}

/// Which debugger runs the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// The built-in Windows engine (Win32 debugging API + dbghelp).
    Native,
    /// A DAP server to forward to: program and arguments.
    Proxy(PathBuf, Vec<String>),
}

impl Backend {
    pub fn describe(&self) -> String {
        match self {
            Backend::Native => {
                "runxc native Windows debugger (Win32 debug API + dbghelp/PDB)".into()
            }
            Backend::Proxy(p, a) if a.iter().any(|x| x.contains("dap")) => format!(
                "{} {} (experimental: gdb may fail to set breakpoints in runX executables; lldb-dap is recommended)",
                p.display(),
                a.join(" ")
            ),
            Backend::Proxy(p, a) => format!("{} {}", p.display(), a.join(" "))
                .trim()
                .to_string(),
        }
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ""] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter()
            .map(|e| dir.join(format!("{name}{e}")))
            .find(|p| p.is_file())
    })
}

/// Choose the debugger: `RUNX_DAP_BACKEND` (`native`, `lldb-dap`, `gdb`, or a path to
/// a DAP server) overrides; otherwise native on Windows x64, else `lldb-dap`
/// (`xcrun -f lldb-dap` on macOS, also `lldb-vscode`). gdb is never chosen
/// automatically: its DAP mode cannot set breakpoints in runX executables yet, so it
/// is only used when asked for with `RUNX_DAP_BACKEND=gdb` (experimental).
pub fn find_backend() -> Result<Backend, String> {
    if let Ok(b) = std::env::var("RUNX_DAP_BACKEND")
        && !b.is_empty()
    {
        return match b.as_str() {
            "native" if cfg!(all(windows, target_arch = "x86_64")) => Ok(Backend::Native),
            "native" => Err("the native debugger is only available on Windows x64".into()),
            "gdb" => find_in_path("gdb")
                .map(|p| Backend::Proxy(p, vec!["--interpreter=dap".into()]))
                .ok_or_else(|| "RUNX_DAP_BACKEND=gdb, but gdb is not in PATH".into()),
            "lldb-dap" => find_lldb_dap()
                .map(|p| Backend::Proxy(p, Vec::new()))
                .ok_or_else(|| "RUNX_DAP_BACKEND=lldb-dap, but lldb-dap was not found".into()),
            path => Ok(Backend::Proxy(PathBuf::from(path), Vec::new())),
        };
    }
    if cfg!(all(windows, target_arch = "x86_64")) {
        return Ok(Backend::Native);
    }
    auto_backend(find_lldb_dap())
}

/// The automatic choice when `RUNX_DAP_BACKEND` is not set (Linux / macOS).
fn auto_backend(lldb_dap: Option<PathBuf>) -> Result<Backend, String> {
    match lldb_dap {
        Some(p) => Ok(Backend::Proxy(p, Vec::new())),
        None => Err(
            "no debugger found: install lldb-dap (LLVM; on macOS it comes with Xcode). \
             gdb can be tried with RUNX_DAP_BACKEND=gdb, but it is experimental and cannot \
             set breakpoints in runX executables yet"
                .into(),
        ),
    }
}

fn find_lldb_dap() -> Option<PathBuf> {
    if let Some(p) = find_in_path("lldb-dap").or_else(|| find_in_path("lldb-vscode")) {
        return Some(p);
    }
    if cfg!(target_os = "macos")
        && let Ok(o) = Command::new("xcrun").args(["-f", "lldb-dap"]).output()
        && o.status.success()
    {
        let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Run the adapter on stdin / stdout until the client disconnects.
pub fn run() -> i32 {
    let out = Out::new(Box::new(std::io::stdout()));
    let backend = match find_backend() {
        Ok(b) => b,
        Err(e) => {
            // Answer `initialize` with the reason, so the editor can show it.
            let stdin = std::io::stdin();
            let mut r = stdin.lock();
            while let Ok(Some(req)) = crate::rpc::read_message(&mut r) {
                if req["type"] == "request" {
                    out.fail(&req, &e);
                    if req["command"] == "disconnect" {
                        break;
                    }
                }
            }
            return 1;
        }
    };
    match backend {
        #[cfg(windows)]
        Backend::Native => win::run(out),
        #[cfg(not(windows))]
        Backend::Native => unreachable!("native backend is Windows-only"),
        Backend::Proxy(p, a) => proxy::run(out, &p, &a),
    }
}

#[cfg(test)]
mod backend_tests {
    use super::*;

    #[test]
    fn gdb_is_never_chosen_automatically() {
        let e = auto_backend(None).unwrap_err();
        assert!(
            e.contains("lldb-dap") && e.contains("RUNX_DAP_BACKEND=gdb"),
            "{e}"
        );
        assert_eq!(
            auto_backend(Some(PathBuf::from("/usr/bin/lldb-dap"))),
            Ok(Backend::Proxy(
                PathBuf::from("/usr/bin/lldb-dap"),
                Vec::new()
            ))
        );
    }
}
