//! 端到端測試：呼叫真正的 runxc 執行檔 → 編譯 → 連結 → 執行原生程式並比對輸出。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use object::{Architecture, BinaryFormat, Object, ObjectSymbol};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn work_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("e2e")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runxc(args: &[&str]) -> Output {
    Command::new(RUNXC)
        .args(args)
        .output()
        .expect("無法執行 runxc")
}

fn host_exe_suffix() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

/// 執行剛產生的程式。部分防毒軟體會在掃描新執行檔時暫時拒絕存取，因此遇到權限錯誤會重試。
fn run_native(exe: &Path) -> Output {
    let start = Instant::now();
    loop {
        match Command::new(exe).output() {
            Ok(o) => return o,
            Err(e)
                if e.kind() == std::io::ErrorKind::PermissionDenied
                    && start.elapsed() < Duration::from_secs(90) =>
            {
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => panic!("無法執行 {}：{e}", exe.display()),
        }
    }
}

/// 編譯 `source` 為目前平台的執行檔並執行，回傳 (stdout, stderr, 結束碼)。
fn compile_and_run(name: &str, source: &str) -> (String, String, i32) {
    let dir = work_dir(name);
    let src = dir.join("main.rux");
    std::fs::write(&src, source).unwrap();
    let exe = dir.join(format!("main{}", host_exe_suffix()));
    let out = runxc(&[src.to_str().unwrap(), "-o", exe.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "編譯失敗：\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(exe.is_file(), "沒有產生執行檔");
    let run = run_native(&exe);
    (
        String::from_utf8(run.stdout).unwrap(),
        String::from_utf8(run.stderr).unwrap(),
        run.status.code().unwrap_or(-1),
    )
}

fn compile_error(name: &str, source: &str) -> String {
    let dir = work_dir(name);
    let src = dir.join("bad.rux");
    std::fs::write(&src, source).unwrap();
    let out = runxc(&[
        src.to_str().unwrap(),
        "-o",
        dir.join("bad.bin").to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1), "預期編譯失敗");
    assert!(!dir.join("bad.bin").exists(), "編譯失敗時不應產生輸出");
    String::from_utf8(out.stderr).unwrap()
}

// ───────────── CLI ─────────────

#[test]
fn version_flag() {
    let out = runxc(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!(
            "runxc {v} (runX v{v}, backend: Cranelift)",
            v = env!("CARGO_PKG_VERSION")
        )
    );
    assert!(runxc(&["-V"]).status.success());
}

#[test]
fn help_flag() {
    let out = runxc(&["--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "USAGE",
        "--target",
        "--emit",
        "aarch64-linux",
        "x86_64-windows",
    ] {
        assert!(text.contains(needle), "說明缺少 {needle}：\n{text}");
    }
}

#[test]
fn cli_errors() {
    assert_eq!(runxc(&[]).status.code(), Some(2));
    assert_eq!(runxc(&["--bogus"]).status.code(), Some(2));
    assert_eq!(
        runxc(&["a.rux", "--target", "riscv64-linux"]).status.code(),
        Some(2)
    );
    let dir = work_dir("cli_errors");
    let txt = dir.join("main.txt");
    std::fs::write(&txt, "--run\n--end\n").unwrap();
    let out = runxc(&[txt.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains(".rux"));
    let out = runxc(&[dir.join("missing.rux").to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn emit_ir() {
    let dir = work_dir("emit_ir");
    let src = dir.join("main.rux");
    std::fs::write(
        &src,
        "--init using io\n--run\nint a = 1\nio.print(a + 2)\nio.print(1 + 2)\n--end\n",
    )
    .unwrap();
    let out = runxc(&[src.to_str().unwrap(), "--emit", "ir"]);
    assert!(out.status.success());
    let ir = String::from_utf8_lossy(&out.stdout);
    assert!(
        ir.contains("%3: i64 = add %1, %2") && ir.contains("write.i64 %3, nl"),
        "{ir}"
    );
    // v0.0.3: constant expressions are folded at compile time
    assert!(
        ir.contains("%4: i64 = const 3") && ir.contains("write.i64 %4, nl"),
        "{ir}"
    );
}

// ───────────── 原生執行 ─────────────

#[test]
fn hello_world() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/hello.rux"))
        .unwrap();
    let (out, err, code) = compile_and_run("hello_world", &src);
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("Hello, runX!\n", "", 0)
    );
}

#[test]
fn arithmetic_example() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/arith.rux"))
        .unwrap();
    let (out, _, code) = compile_and_run("arith", &src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "a + b = 10\na - b = 4\na * b = 21\na / b = 2\n(a + b) * -2 = -20\n位元組長度：14\n7000000\n"
    );
}

#[test]
fn integer_semantics() {
    let (out, _, code) = compile_and_run(
        "integers",
        "--init using io
--run
    int max = 9223372036854775807
    int min = -max - 1
    io.print(max)
    io.print(min)
    io.print(min / -1)
    io.print(max + 1)
    io.print(-7 / 2)
    io.print(7 / -2)
    io.print(0)
    io.print(-0)
    io.print(1 - 2 - 3)
    io.print(2 + 3 * 4 - 10 / 5)
    io.print((2 + 3) * (4 - 10) / 5)
    io.print(1_000_000)
--end
",
    );
    assert_eq!(code, 0);
    let expected = [
        "9223372036854775807",
        "-9223372036854775808",
        "-9223372036854775808", // 環繞
        "-9223372036854775808", // 環繞
        "-3",                   // 向 0 截斷
        "-3",
        "0",
        "0",
        "-4",
        "12",
        "-6",
        "1000000",
    ];
    assert_eq!(out, expected.join("\n") + "\n");
}

#[test]
fn strings_and_variables() {
    let (out, _, code) = compile_and_run(
        "strings",
        "--init using string
--init using io
--run
    string s = \"tab:\\t|quote:\\\"|backslash:\\\\\"
    io.print(s)
    s = \"\"
    io.print(string.len(s))
    io.write(\"no newline\")
    io.write(\" -> \")
    io.print(\"中文 ✓\")
    io.print(string.len(\"中文\"))
    int n = string.len(\"abc\") * 2
    io.print(n)
--end
",
    );
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "tab:\t|quote:\"|backslash:\\\n0\nno newline -> 中文 ✓\n6\n6\n"
    );
}

#[test]
fn division_by_zero_is_runtime_error() {
    let (out, err, code) = compile_and_run(
        "divzero",
        "--init using io\n--run\n    int z = 0\n    io.print(\"before\")\n    io.print(10 / z)\n    io.print(\"after\")\n--end\n",
    );
    assert_eq!(out, "before\n");
    assert_eq!(err, "runX runtime error: division by zero\n");
    assert_eq!(code, 1);
}

#[test]
fn empty_program() {
    let (out, _, code) = compile_and_run("empty", "--run\n--end\n");
    assert_eq!((out.as_str(), code), ("", 0));
}

// ───────────── 編譯錯誤與行列定位 ─────────────

#[test]
fn error_reports_line_and_column() {
    let err = compile_error(
        "err_undefined",
        "--init using io\n--run\n    io.print(mesage)\n--end\n",
    );
    assert!(
        err.contains("error[E0207]: cannot find variable `mesage` in this scope"),
        "{err}"
    );
    assert!(err.contains("bad.rux:3:14"), "{err}");
    assert!(err.contains("3 |     io.print(mesage)"), "{err}");
    assert!(err.contains("             ^^^^^^"), "{err}");
}

#[test]
fn error_type_mismatch() {
    let err = compile_error(
        "err_type",
        "--init using string\n--run\n  int a = 1\n  string b = a\n--end\n",
    );
    assert!(
        err.contains("error[E0206]") && err.contains("bad.rux:4:14"),
        "{err}"
    );
}

#[test]
fn error_missing_library() {
    let err = compile_error("err_lib", "--run\n  io.print(1)\n--end\n");
    assert!(
        err.contains("error[E0203]")
            && err.contains("--init using io")
            && err.contains("bad.rux:2:3"),
        "{err}"
    );
}

#[test]
fn error_syntax_and_count() {
    // 語法錯誤會逐行回報（錯誤復原），並統計總數。
    let err = compile_error(
        "err_syntax",
        "--init using io\n--run\n  int a = (1 + 2\n  io.print(1 +)\n",
    );
    assert!(
        err.contains("error[E0101]: expected `)`, found newline") && err.contains("bad.rux:3:17"),
        "{err}"
    );
    assert!(
        err.contains("error[E0101]: expected an expression, found `)`")
            && err.contains("bad.rux:4:15"),
        "{err}"
    );
    assert!(err.contains("error[E0103]"), "{err}");
    assert!(err.contains("due to 3 previous errors"), "{err}");
}

#[test]
fn error_lexer_stops_before_parse() {
    let err = compile_error("err_lex", "--run\n  int a = 5 $ 3\n--end\n");
    assert!(
        err.contains("error[E0001]") && err.contains("bad.rux:2:13"),
        "{err}"
    );
    assert!(err.contains("due to 1 previous error"), "{err}");
}

// ───────────── 跨架構產物 ─────────────

fn emit_object(name: &str, target: &str) -> Vec<u8> {
    let dir = work_dir(&format!("obj_{name}"));
    let src = dir.join("main.rux");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/examples/arith.rux"),
        &src,
    )
    .unwrap();
    let obj = dir.join("main.o");
    let out = runxc(&[
        src.to_str().unwrap(),
        "--target",
        target,
        "--emit",
        "obj",
        "-o",
        obj.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{target}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::read(obj).unwrap()
}

fn check_object(target: &str, format: BinaryFormat, arch: Architecture, entry: &str) {
    let bytes = emit_object(target, target);
    let file =
        object::File::parse(&*bytes).unwrap_or_else(|e| panic!("{target}: 無法解析目的檔：{e}"));
    assert_eq!(file.format(), format, "{target}");
    assert_eq!(file.architecture(), arch, "{target}");
    let names: Vec<String> = file
        .symbols()
        .filter_map(|s| s.name().ok().map(String::from))
        .collect();
    assert!(
        names.iter().any(|n| n == entry),
        "{target}: 缺少進入點 {entry}，現有符號 {names:?}"
    );
    assert!(
        names.iter().any(|n| n.ends_with("runx_main")),
        "{target}: 缺少 runx_main"
    );
}

#[test]
fn object_x86_64_windows() {
    check_object(
        "x86_64-windows",
        BinaryFormat::Coff,
        Architecture::X86_64,
        "runx_entry",
    );
}

#[test]
fn object_aarch64_windows() {
    check_object(
        "aarch64-windows",
        BinaryFormat::Coff,
        Architecture::Aarch64,
        "runx_entry",
    );
}

#[test]
fn object_x86_64_linux() {
    check_object(
        "x86_64-linux",
        BinaryFormat::Elf,
        Architecture::X86_64,
        "_start",
    );
}

#[test]
fn object_aarch64_linux() {
    check_object(
        "aarch64-linux",
        BinaryFormat::Elf,
        Architecture::Aarch64,
        "_start",
    );
}

#[test]
fn object_x86_64_macos() {
    check_object(
        "x86_64-macos",
        BinaryFormat::MachO,
        Architecture::X86_64,
        "_main",
    );
}

#[test]
fn object_aarch64_macos() {
    check_object(
        "aarch64-macos",
        BinaryFormat::MachO,
        Architecture::Aarch64,
        "_main",
    );
}

/// 嘗試連結指定目標的執行檔；沒有可用連結器時回傳 None（並印出略過原因）。
fn link_for(target: &str) -> Option<Vec<u8>> {
    let dir = work_dir(&format!("link_{target}"));
    let src = dir.join("main.rux");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/examples/hello.rux"),
        &src,
    )
    .unwrap();
    let exe = dir.join("main.bin");
    let out = runxc(&[
        src.to_str().unwrap(),
        "--target",
        target,
        "-o",
        exe.to_str().unwrap(),
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && err.contains("no linker found") {
        eprintln!("略過 {target}：{err}");
        return None;
    }
    assert!(out.status.success(), "{target}: {err}");
    Some(std::fs::read(exe).unwrap())
}

#[test]
fn link_linux_executables() {
    for (target, arch) in [
        ("x86_64-linux", Architecture::X86_64),
        ("aarch64-linux", Architecture::Aarch64),
    ] {
        let Some(bytes) = link_for(target) else {
            continue;
        };
        let file = object::File::parse(&*bytes).unwrap();
        assert_eq!(file.format(), BinaryFormat::Elf);
        assert_eq!(file.architecture(), arch);
        assert_eq!(
            file.kind(),
            object::ObjectKind::Executable,
            "{target} 應為靜態執行檔"
        );
        assert!(file.entry() != 0);
    }
}

#[test]
fn link_windows_executables() {
    if !cfg!(windows) {
        return;
    }
    for (target, arch) in [
        ("x86_64-windows", Architecture::X86_64),
        ("aarch64-windows", Architecture::Aarch64),
    ] {
        let Some(bytes) = link_for(target) else {
            continue;
        };
        let file = object::File::parse(&*bytes).unwrap();
        assert_eq!(file.format(), BinaryFormat::Pe);
        assert_eq!(file.architecture(), arch);
        let imports: Vec<String> = file
            .imports()
            .unwrap()
            .filter_map(|i| i.ok())
            .map(|i| format!("{:?}", i.name()))
            .collect();
        assert!(
            imports.iter().any(|i| i.contains("WriteFile")),
            "{target}: {imports:?}"
        );
        assert!(
            imports.iter().all(|i| !i.contains("printf")),
            "不應依賴 C 執行期"
        );
    }
}
