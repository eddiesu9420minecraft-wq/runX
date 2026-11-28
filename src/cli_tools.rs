//! `runxc fmt`, `runxc test` and `runxc doctor`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use runx::project::{self, MANIFEST};
use runx::target::{Os, Target};
use runx::{VERSION, error, info, ok, warn};

use crate::{CmdResult, Failure, Opts, Profile, current_dir, json_escape, plural, shown};

/// `.rux` files under `dir`, skipping build output and hidden directories.
fn rux_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if name != "build"
                && name != "target"
                && name != "node_modules"
                && !name.starts_with('.')
            {
                rux_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rux") {
            out.push(p);
        }
    }
}

fn project_root() -> Result<PathBuf, String> {
    let cwd = current_dir()?;
    Ok(project::find_manifest(&cwd)
        .and_then(|m| m.parent().map(Path::to_path_buf))
        .unwrap_or(cwd))
}

// ───────────── fmt ─────────────

pub fn cmd_fmt(o: Opts) -> CmdResult {
    if o.stdin {
        use std::io::Read;
        let mut src = String::new();
        std::io::stdin()
            .read_to_string(&mut src)
            .map_err(|e| format!("cannot read stdin: {e}"))?;
        let out = runx::fmt::format_source(&src)?;
        if o.check {
            return Ok(if out == src { 0 } else { 1 });
        }
        print!("{out}");
        return Ok(0);
    }
    let files: Vec<PathBuf> = if o.positional.is_empty() {
        let cwd = current_dir()?;
        if project::find_manifest(&cwd).is_none() {
            return Err(format!(
                "no files given and no {MANIFEST} found: use `runxc fmt FILE.rux` or run it inside a project"
            )
            .into());
        }
        let mut v = Vec::new();
        rux_files(&project_root()?, &mut v);
        v
    } else {
        o.positional.iter().map(PathBuf::from).collect()
    };
    let mut changed = Vec::new();
    let mut failed = 0;
    for f in &files {
        let src = std::fs::read_to_string(f)
            .map_err(|e| format!("cannot read `{}`: {e}", f.display()))?;
        match runx::fmt::format_source(&src) {
            Ok(out) if out == src => {}
            Ok(out) => {
                if !o.check {
                    std::fs::write(f, &out)
                        .map_err(|e| format!("cannot write `{}`: {e}", f.display()))?;
                }
                changed.push(f.clone());
            }
            Err(e) => {
                error!("{}: {e}", shown(f));
                failed += 1;
            }
        }
    }
    if o.json {
        let list: Vec<String> = changed
            .iter()
            .map(|p| json_escape(&p.display().to_string()))
            .collect();
        println!(
            "{{\"files\":{},\"{}\":[{}],\"errors\":{failed}}}",
            files.len(),
            if o.check { "unformatted" } else { "formatted" },
            list.join(",")
        );
    } else if o.check {
        for c in &changed {
            warn!("Needs formatting: {}", shown(c));
        }
        if changed.is_empty() && failed == 0 {
            ok!("{} already formatted", plural(files.len(), "file"));
        }
    } else {
        for c in &changed {
            ok!("Formatted {}", shown(c));
        }
        if changed.is_empty() && failed == 0 {
            ok!("{} already formatted", plural(files.len(), "file"));
        }
    }
    Ok(if failed > 0 || (o.check && !changed.is_empty()) {
        1
    } else {
        0
    })
}

// ───────────── test ─────────────

struct TestResult {
    name: String,
    passed: bool,
    message: String,
    exit_code: Option<i32>,
    stdout: String,
    compile_ms: f64,
    run_ms: f64,
}

fn read_expect(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.replace("\r\n", "\n"))
}

fn run_with_timeout(
    exe: &Path,
    dir: &Path,
    limit: Duration,
) -> Result<(Option<i32>, String, String, Duration), String> {
    let start = Instant::now();
    let mut child = Command::new(exe)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut err, &mut b);
        b
    });
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let o = t_out.join().unwrap_or_default();
            let e = t_err.join().unwrap_or_default();
            return Ok((
                status.code(),
                String::from_utf8_lossy(&o).replace("\r\n", "\n"),
                String::from_utf8_lossy(&e).to_string(),
                start.elapsed(),
            ));
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("timed out after {} s", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `runxc test [FILTER]`: build and run every `tests/*.rux`. A test passes when it
/// exits with the code in `<name>.code` (default 0) and, if `<name>.out` exists,
/// prints exactly that to stdout.
pub fn cmd_test(o: Opts) -> CmdResult {
    let root = project_root()?;
    let mut files = Vec::new();
    rux_files(&root.join("tests"), &mut files);
    let filter = o.positional.first().cloned().unwrap_or_default();
    files.retain(|f| {
        f.file_stem()
            .is_some_and(|s| s.to_string_lossy().contains(&filter))
    });
    let host = Target::host().ok_or("cannot detect the host platform")?;
    let me = std::env::current_exe().map_err(|e| format!("cannot find runxc itself: {e}"))?;
    let profile = o.profile.unwrap_or(Profile::Debug);
    let out_dir = root.join("build").join("test");
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("cannot create `{}`: {e}", out_dir.display()))?;
    let started = Instant::now();
    let mut results = Vec::new();
    if files.is_empty() && !o.json {
        info!("No tests found in {}", shown(&root.join("tests")));
    }
    for f in &files {
        let name = f
            .strip_prefix(root.join("tests"))
            .unwrap_or(f)
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/");
        let exe = out_dir.join(format!("{}{}", name.replace('/', "_"), host.exe_suffix()));
        let mut c = Command::new(&me);
        c.arg(f)
            .arg("-o")
            .arg(&exe)
            .args(["--quiet", "--no-color"])
            .env("NO_COLOR", "1");
        if profile == Profile::Debug {
            c.arg("-g");
        } else {
            c.args(["-O", "2"]);
        }
        let t = Instant::now();
        let build = c.output().map_err(|e| format!("cannot run runxc: {e}"))?;
        let compile_ms = t.elapsed().as_secs_f64() * 1000.0;
        if !build.status.success() {
            results.push(TestResult {
                name,
                passed: false,
                message: format!(
                    "compile error:\n{}",
                    String::from_utf8_lossy(&build.stderr).trim_end()
                ),
                exit_code: None,
                stdout: String::new(),
                compile_ms,
                run_ms: 0.0,
            });
            continue;
        }
        let want_code: i32 = read_expect(&f.with_extension("code"))
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let want_out = read_expect(&f.with_extension("out"));
        let r = match run_with_timeout(&exe, &root, Duration::from_secs(60)) {
            Ok((code, stdout, stderr, d)) => {
                let mut problems = Vec::new();
                if code != Some(want_code) {
                    problems.push(format!("exit code {code:?}, expected {want_code}"));
                }
                if let Some(w) = &want_out
                    && *w != stdout
                {
                    problems.push(format!(
                        "stdout differs\n--- expected\n{w}--- got\n{stdout}"
                    ));
                }
                if !stderr.is_empty() && !problems.is_empty() {
                    problems.push(format!("stderr:\n{stderr}"));
                }
                TestResult {
                    name,
                    passed: problems.is_empty(),
                    message: problems.join("\n"),
                    exit_code: code,
                    stdout,
                    compile_ms,
                    run_ms: d.as_secs_f64() * 1000.0,
                }
            }
            Err(e) => TestResult {
                name,
                passed: false,
                message: e,
                exit_code: None,
                stdout: String::new(),
                compile_ms,
                run_ms: 0.0,
            },
        };
        results.push(r);
    }
    let passed = results.iter().filter(|r| r.passed).count();
    let failed = results.len() - passed;
    if o.json {
        let items: Vec<String> = results
            .iter()
            .map(|r| {
                format!(
                    "{{\"name\":{},\"passed\":{},\"exitCode\":{},\"compileMs\":{:.3},\"runMs\":{:.3},\"message\":{},\"stdout\":{}}}",
                    json_escape(&r.name),
                    r.passed,
                    r.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "null".into()),
                    r.compile_ms,
                    r.run_ms,
                    json_escape(&r.message),
                    json_escape(&r.stdout)
                )
            })
            .collect();
        println!(
            "{{\"tests\":[{}],\"passed\":{passed},\"failed\":{failed},\"totalMs\":{:.3}}}",
            items.join(","),
            started.elapsed().as_secs_f64() * 1000.0
        );
    } else {
        for r in &results {
            if r.passed {
                ok!("test {} ... ok ({:.1} ms)", r.name, r.run_ms);
            } else {
                error!("test {} ... FAILED\n{}", r.name, r.message);
            }
        }
        let summary = format!(
            "{} passed, {} failed in {}",
            passed,
            failed,
            runx::log::duration(started.elapsed())
        );
        if failed == 0 {
            ok!("{summary}");
        } else {
            error!("{summary}");
        }
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

// ───────────── doctor ─────────────

struct Check {
    name: &'static str,
    status: &'static str,
    detail: String,
}

fn which(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ""] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter()
            .map(|e| dir.join(format!("{name}{e}")))
            .find(|p| p.is_file())
    })
}

/// `runxc doctor`: what this machine can build and debug.
pub fn cmd_doctor(o: Opts) -> CmdResult {
    let mut checks = Vec::new();
    let host = Target::host();
    checks.push(Check {
        name: "runxc",
        status: "ok",
        detail: format!(
            "runxc {VERSION} at {}",
            std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        ),
    });
    match host {
        Some(h) => {
            checks.push(Check {
                name: "host",
                status: "ok",
                detail: h.to_string(),
            });
            checks.push(match runx::linker::find_linker(h, o.linker.as_deref()) {
                Ok(l) => Check {
                    name: "linker",
                    status: "ok",
                    detail: l,
                },
                Err(e) => Check {
                    name: "linker",
                    status: "error",
                    detail: e,
                },
            });
            checks.push(match runx::dap::find_backend() {
                Ok(b) => Check {
                    name: "debugger",
                    status: "ok",
                    detail: b.describe(),
                },
                Err(e) => Check {
                    name: "debugger",
                    status: "warning",
                    detail: e,
                },
            });
            if h.os == Os::MacOs {
                checks.push(match which("dsymutil") {
                    Some(p) => Check {
                        name: "dsymutil",
                        status: "ok",
                        detail: p.display().to_string(),
                    },
                    None => Check {
                        name: "dsymutil",
                        status: "warning",
                        detail:
                            "not found: debug builds need it (install the Xcode command line tools)"
                                .into(),
                    },
                });
                if let Ok(out) = Command::new("DevToolsSecurity").arg("-status").output() {
                    let s = String::from_utf8_lossy(&out.stdout).to_string()
                        + &String::from_utf8_lossy(&out.stderr);
                    let enabled = s.contains("enabled");
                    checks.push(Check {
                        name: "developer mode",
                        status: if enabled { "ok" } else { "warning" },
                        detail: if enabled {
                            s.trim().to_string()
                        } else {
                            format!("{} — debugging over SSH / without a GUI needs `sudo DevToolsSecurity -enable`", s.trim())
                        },
                    });
                }
            }
            if h.os == Os::Linux
                && let Ok(v) = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope")
            {
                let v = v.trim().to_string();
                checks.push(Check {
                    name: "ptrace",
                    status: if v == "3" { "error" } else { "ok" },
                    detail: format!(
                        "kernel.yama.ptrace_scope = {v}{}",
                        if v == "3" {
                            " (debugging is disabled)"
                        } else {
                            ""
                        }
                    ),
                });
            }
        }
        None => checks.push(Check {
            name: "host",
            status: "error",
            detail:
                "unsupported host platform (runxc targets x86_64/aarch64 Windows, Linux, macOS)"
                    .into(),
        }),
    }
    let cwd = current_dir()?;
    checks.push(match project::find_manifest(&cwd) {
        Some(m) => match project::load(&m) {
            Ok(p) => Check {
                name: "project",
                status: "ok",
                detail: format!("{} v{} ({})", p.name, p.version, m.display()),
            },
            Err(e) => Check {
                name: "project",
                status: "error",
                detail: e,
            },
        },
        None => Check {
            name: "project",
            status: "ok",
            detail: format!("no {MANIFEST} in {} (not inside a project)", cwd.display()),
        },
    });
    let healthy = checks.iter().all(|c| c.status != "error");
    if o.json {
        let items: Vec<String> = checks
            .iter()
            .map(|c| {
                format!(
                    "{{\"name\":\"{}\",\"status\":\"{}\",\"detail\":{}}}",
                    c.name,
                    c.status,
                    json_escape(&c.detail)
                )
            })
            .collect();
        println!(
            "{{\"version\":\"{VERSION}\",\"host\":{},\"ok\":{healthy},\"checks\":[{}]}}",
            host.map(|h| format!("\"{h}\""))
                .unwrap_or_else(|| "null".into()),
            items.join(",")
        );
    } else {
        for c in &checks {
            match c.status {
                "ok" => ok!("{:<15} {}", c.name, c.detail),
                "warning" => warn!("{:<15} {}", c.name, c.detail),
                _ => error!("{:<15} {}", c.name, c.detail),
            }
        }
    }
    if healthy {
        Ok(0)
    } else {
        Err(Failure::Reported)
    }
}
