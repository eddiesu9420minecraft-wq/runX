//! Compiler logger: `[ HH:MM:SS ] LEVEL Message` on stderr, never on the program's stdout.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn work_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("e2e_logging")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe_name(stem: &str) -> String {
    format!("{stem}{}", if cfg!(windows) { ".exe" } else { "" })
}

fn runxc(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut c = Command::new(RUNXC);
    c.args(args).current_dir(dir);
    for k in ["NO_COLOR", "FORCE_COLOR", "CLICOLOR_FORCE"] {
        c.env_remove(k);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().expect("failed to start runxc")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

/// A project whose program prints Unicode text and runs a shell command.
fn project(name: &str, source: &str) -> PathBuf {
    let dir = work_dir(name);
    std::fs::write(
        dir.join("runx.toml"),
        format!(
            "[project]\nname = \"LogTest\"\n\n[build]\noutput = \"out/{}\"\noptimization = 2\n",
            exe_name("app")
        ),
    )
    .unwrap();
    std::fs::write(dir.join("main.rux"), source).unwrap();
    dir
}

const PROGRAM: &str = "--init using io\n--init using shell\n--main\n    io.print(\"你好，runX\")\n    io.write(\"no newline\")\n--end\n--run shell(\"echo from-shell\")\n";
const LEVELS: [&str; 9] = [
    "INFO ", "BUILD", "LINK ", "OK   ", "WARN ", "ERROR", "RUN  ", "EXIT ", "DEBUG",
];

/// Every non-diagnostic stderr line must be a well-formed log line.
fn log_lines(stderr: &str) -> Vec<&str> {
    stderr.lines().filter(|l| l.starts_with('[')).collect()
}

fn assert_format(line: &str) {
    let b = line.as_bytes();
    assert!(line.len() > 19, "{line}");
    assert_eq!(&line[0..2], "[ ", "{line}");
    assert_eq!(&line[10..13], " ] ", "{line}");
    for i in [2, 3, 5, 6, 8, 9] {
        assert!(b[i].is_ascii_digit(), "two-digit time fields: {line}");
    }
    assert_eq!((b[4], b[7]), (b':', b':'), "{line}");
    let (h, m, s): (u32, u32, u32) = (
        line[2..4].parse().unwrap(),
        line[5..7].parse().unwrap(),
        line[8..10].parse().unwrap(),
    );
    assert!(h < 24 && m < 60 && s < 60, "24-hour clock: {line}");
    assert!(LEVELS.contains(&&line[13..18]), "unknown level in {line}");
    assert_eq!(&line[18..19], " ", "{line}");
}

#[test]
fn run_logs_are_well_formed_and_program_output_is_untouched() {
    let dir = project("format", PROGRAM);
    let out = runxc(&dir, &["run"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    // Program stdout: exactly what the program wrote, no timestamps, Unicode intact.
    assert_eq!(text(&out.stdout), "你好，runX\nno newlinefrom-shell\n");
    let err = text(&out.stderr);
    let lines = log_lines(&err);
    assert!(!lines.is_empty());
    for l in &lines {
        assert_format(l);
    }
    let tags: Vec<&str> = lines.iter().map(|l| l[13..18].trim_end()).collect();
    assert_eq!(tags, vec!["BUILD", "LINK", "OK", "RUN", "EXIT"], "{err}");
    let build = lines[0];
    assert!(build.contains("for "), "{build}");
    assert!(
        build.contains("opt-level 2 (speed_and_size)"),
        "optimization level: {build}"
    );
    let host = if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    };
    assert!(build.contains(host), "target platform: {build}");
    assert!(
        build.contains("x86_64") || build.contains("ARM64"),
        "CPU architecture: {build}"
    );
    assert!(lines[4].contains("Process exited with code 0 in "), "{err}");
}

#[test]
fn reported_size_and_timestamps_are_real() {
    let dir = project("real_values", PROGRAM);
    let before = chrono::Local::now();
    let out = runxc(&dir, &["build"], &[]);
    let after = chrono::Local::now();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    let ok = log_lines(&err)
        .into_iter()
        .find(|l| l.contains("OK    Built"))
        .unwrap()
        .to_string();
    // "Built out\app.exe: 5,120 bytes (5.00 KiB), 48.1 ms total (compile 7.4 ms, link 37.3 ms)"
    let size_text = ok
        .split(": ")
        .nth(1)
        .unwrap()
        .split(" bytes")
        .next()
        .unwrap();
    let reported: u64 = size_text.replace(',', "").parse().unwrap();
    let actual = std::fs::metadata(dir.join("out").join(exe_name("app")))
        .unwrap()
        .len();
    assert_eq!(reported, actual, "{ok}");
    assert!(
        ok.contains(" ms total (compile ") && ok.contains(", link "),
        "{ok}"
    );
    // The timestamp is the local wall-clock time of the run.
    let stamp = chrono::NaiveTime::parse_from_str(&ok[2..10], "%H:%M:%S").unwrap();
    let (lo, hi) = (
        before.time() - chrono::Duration::seconds(1),
        after.time() + chrono::Duration::seconds(1),
    );
    assert!(
        (lo <= stamp && stamp <= hi) || lo > hi,
        "{stamp} not within [{lo}, {hi}]"
    );
}

#[test]
fn exit_code_is_reported_and_passed_through() {
    let dir = project("exit_code", "--init using shell\n--run shell(\"exit 5\")\n");
    let out = runxc(&dir, &["run"], &[("FORCE_COLOR", "1")]);
    assert_eq!(out.status.code(), Some(5));
    let err = text(&out.stderr);
    assert!(err.contains("Process exited with code 5 in "), "{err}");
    // EXIT is red for a non-zero code, green for zero.
    assert!(err.contains("\x1b[1;31mEXIT "), "{err:?}");
    let ok = project("exit_zero", PROGRAM);
    let err = text(&runxc(&ok, &["run"], &[("FORCE_COLOR", "1")]).stderr);
    assert!(err.contains("\x1b[1;32mEXIT "), "{err:?}");
}

#[test]
fn quiet_hides_logs_but_keeps_program_output_and_errors() {
    let dir = project("quiet", PROGRAM);
    let out = runxc(&dir, &["run", "--quiet"], &[]);
    assert!(out.status.success());
    assert_eq!(text(&out.stdout), "你好，runX\nno newlinefrom-shell\n");
    assert_eq!(text(&out.stderr), "", "--quiet must not print logs");
    std::fs::write(dir.join("main.rux"), "--main\n    oops()\n--end\n").unwrap();
    let out = runxc(&dir, &["run", "--quiet"], &[]);
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(err.contains("error[E0221]"), "diagnostics are kept: {err}");
    assert!(
        err.contains("ERROR Could not compile"),
        "errors are kept: {err}"
    );
    assert!(!err.contains("BUILD"), "{err}");
}

#[test]
fn verbose_shows_every_stage() {
    let dir = project("verbose", PROGRAM);
    let out = runxc(&dir, &["build", "--verbose"], &[]);
    assert!(out.status.success());
    let err = text(&out.stderr);
    for stage in [
        "BUILD Lexed ",
        "BUILD Parsed in ",
        "BUILD Type-checked in ",
        "BUILD Lowered to runX IR in ",
        "BUILD Generated ",
        "LINK  Linked with ",
        "INFO  Verified ",
        "OK    Built ",
        "INFO  SHA-256 ",
    ] {
        assert!(err.contains(stage), "missing `{stage}` in:\n{err}");
    }
    assert!(!err.contains("DEBUG"), "{err}");
    for l in log_lines(&err) {
        assert_format(l);
    }
}

#[test]
fn debug_shows_compiler_internals() {
    let dir = project("debug", PROGRAM);
    let out = runxc(&dir, &["build", "--debug"], &[]);
    assert!(out.status.success());
    let err = text(&out.stderr);
    for needle in [
        "DEBUG runxc ",
        "DEBUG Using manifest ",
        "DEBUG Runtime pieces: write",
        "shell",
        "DEBUG ir | entry {",
        "DEBUG Linker command: ",
        "DEBUG Temporary object file: ",
    ] {
        assert!(err.contains(needle), "missing `{needle}` in:\n{err}");
    }
}

#[test]
fn colors_follow_flags_and_environment() {
    let dir = project("colors", PROGRAM);
    // Piped stderr: no colors by default.
    let plain = text(&runxc(&dir, &["build"], &[]).stderr);
    assert!(!plain.contains('\x1b'), "{plain:?}");
    // Forced colors: level tags are colored.
    let forced = text(&runxc(&dir, &["build"], &[("FORCE_COLOR", "1")]).stderr);
    assert!(
        forced.contains("\x1b[1;34mBUILD"),
        "BUILD is blue: {forced:?}"
    );
    assert!(
        forced.contains("\x1b[1;35mLINK "),
        "LINK is magenta: {forced:?}"
    );
    assert!(
        forced.contains("\x1b[1;32mOK   "),
        "OK is green: {forced:?}"
    );
    // --no-color and NO_COLOR win over FORCE_COLOR.
    let off = text(&runxc(&dir, &["build", "--no-color"], &[("FORCE_COLOR", "1")]).stderr);
    assert!(!off.contains('\x1b'), "{off:?}");
    let off = text(&runxc(&dir, &["build"], &[("FORCE_COLOR", "1"), ("NO_COLOR", "1")]).stderr);
    assert!(!off.contains('\x1b'), "{off:?}");
    // Diagnostics are colored rustc-style when colors are on.
    std::fs::write(dir.join("main.rux"), "--main\n    x = 1\n--end\n").unwrap();
    let diag = text(&runxc(&dir, &["build"], &[("FORCE_COLOR", "1")]).stderr);
    assert!(diag.contains("\x1b[1;31merror[E0207]"), "{diag:?}");
    assert!(diag.contains("\x1b[1;31mERROR"), "{diag:?}");
}

#[test]
fn warnings_use_warn_level() {
    let dir = project("warn", "--init using io\n--run\n    io.print(1)\n--end\n");
    let out = runxc(&dir, &["run"], &[]);
    assert!(out.status.success());
    let err = text(&out.stderr);
    assert!(err.contains("warning[W0001]"), "{err}");
    assert!(err.contains("WARN  `"), "{err}");
    assert!(err.contains("generated 1 warning"), "{err}");
    assert_eq!(text(&out.stdout), "1\n");
}

#[test]
fn json_check_and_emit_ir_keep_stdout_clean() {
    let dir = project("json", PROGRAM);
    let out = runxc(
        &dir,
        &["check", "main.rux", "--message-format", "json", "--verbose"],
        &[],
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout is pure JSON");
    assert!(v["diagnostics"].as_array().unwrap().is_empty());
    std::fs::write(dir.join("bad.rux"), "--main\n    x = 1\n--end\n").unwrap();
    let out = runxc(&dir, &["check", "bad.rux", "--message-format", "json"], &[]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["diagnostics"][0]["code"], "E0207");
    let out = runxc(&dir, &["main.rux", "--emit", "ir", "--verbose"], &[]);
    let ir = text(&out.stdout);
    assert!(ir.starts_with("str.0 = "), "{ir}");
    assert!(!ir.contains("[ "), "no log lines on stdout: {ir}");
}

#[test]
fn single_file_mode_logs_target_and_link() {
    let dir = work_dir("single");
    std::fs::write(dir.join("main.rux"), PROGRAM).unwrap();
    let out = runxc(
        &dir,
        &[
            "main.rux",
            "--target",
            "aarch64-linux",
            "-O",
            "0",
            "-o",
            "app",
        ],
        &[],
    );
    let err = text(&out.stderr);
    if err.contains("no linker found") {
        eprintln!("skipped: {err}");
        return;
    }
    assert!(out.status.success(), "{err}");
    assert!(
        err.contains("for aarch64-linux (ARM64, Linux), opt-level 0 (none)"),
        "{err}"
    );
    assert!(err.contains("LINK  Linked with "), "{err}");
    assert_eq!(text(&out.stdout), "");
}

#[test]
fn conflicting_flags_are_rejected() {
    let dir = work_dir("conflict");
    let out = runxc(&dir, &["build", "--quiet", "--verbose"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("ERROR `--quiet` cannot be combined"));
}
