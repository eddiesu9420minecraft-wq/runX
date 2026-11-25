//! v0.0.2 端到端測試：自訂函數、--run / --main、Shell、runx.toml 專案系統與 CLI。
//! 每個測試都會呼叫真正的 runxc → 編譯 → 連結 → 執行原生程式。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use object::{Architecture, BinaryFormat, Object, ObjectSymbol};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn work_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("e2e_v002")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runxc_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(RUNXC)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("無法執行 runxc")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

fn exe_name(stem: &str) -> String {
    format!("{stem}{}", if cfg!(windows) { ".exe" } else { "" })
}

/// 執行剛產生的程式；防毒軟體掃描期間的暫時性存取拒絕會重試。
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

/// 編譯並執行，回傳 (stdout, stderr, 結束碼)；stdout/stderr 的 CRLF 會正規化為 LF。
fn compile_and_run(name: &str, source: &str) -> (String, String, i32) {
    let dir = work_dir(name);
    std::fs::write(dir.join("main.rux"), source).unwrap();
    let exe = dir.join(exe_name("main"));
    let out = runxc_in(&dir, &["main.rux", "-o", exe.to_str().unwrap()]);
    assert!(out.status.success(), "編譯失敗：\n{}", text(&out.stderr));
    let run = run_native(&exe);
    (
        text(&run.stdout),
        text(&run.stderr),
        run.status.code().unwrap_or(-1),
    )
}

fn compile_error(name: &str, source: &str) -> String {
    let dir = work_dir(name);
    std::fs::write(dir.join("bad.rux"), source).unwrap();
    let out = runxc_in(&dir, &["bad.rux", "-o", "bad.bin"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "預期編譯失敗：{}",
        text(&out.stderr)
    );
    assert!(!dir.join("bad.bin").exists());
    text(&out.stderr)
}

// ───────────── 最終驗收程式 ─────────────

const ACCEPTANCE: &str = include_str!("../examples/v002_acceptance.rux");

#[test]
fn acceptance_program() {
    let (out, err, code) = compile_and_run("acceptance", ACCEPTANCE);
    assert_eq!(
        out, "6\n5\n500\n300\nHello, runX v0.0.2!\n",
        "stderr: {err}"
    );
    assert_eq!(code, 0);
}

// ───────────── 自訂函數 ─────────────

#[test]
fn function_without_params() {
    let (out, _, code) = compile_and_run(
        "fn_no_params",
        "--init using io\n\nmain {\n    io.print(6)\n}\n\n--run main\n",
    );
    assert_eq!((out.as_str(), code), ("6\n", 0));
}

#[test]
fn function_with_params_via_run() {
    let (out, _, _) = compile_and_run(
        "fn_params",
        "--init using io\n\nadd(int a, int b) {\n    io.print(a + b)\n}\n\n--run add(100, 200)\n",
    );
    assert_eq!(out, "300\n");
}

#[test]
fn int_and_string_returns() {
    let (out, _, _) = compile_and_run(
        "fn_returns",
        "--init using io\n--init using string\n\
         add(int a, int b) -> int {\n    return a + b\n}\n\
         pick(int n, string a, string b) -> string {\n    io.write(\"\")\n    return b\n}\n\
         name() -> string {\n    return \"runX\"\n}\n\
         --main\n\
             int result = add(100, 200)\n\
             io.print(result)\n\
             string s = pick(1, \"first\", \"second\")\n\
             io.print(s)\n\
             io.print(string.len(name()))\n\
             io.print(name())\n\
         --end\n",
    );
    assert_eq!(out, "300\nsecond\n4\nrunX\n");
}

#[test]
fn functions_call_each_other_and_forward_reference() {
    let (out, _, _) = compile_and_run(
        "fn_calls",
        "--init using io\n\
         calculate(int x) -> int {\n    return multiply(x, 2)\n}\n\
         multiply(int a, int b) -> int {\n    return a * b\n}\n\
         main {\n    io.print(calculate(100))\n    io.print(multiply(calculate(3), calculate(4)))\n}\n\
         --run main\n",
    );
    assert_eq!(out, "200\n48\n");
}

#[test]
fn many_parameters_follow_the_abi() {
    // 10 個 int 參數加上 string：超過暫存器數量，會用到堆疊傳遞參數。
    let (out, _, _) = compile_and_run(
        "fn_many_params",
        "--init using io\n--init using string\n\
         sum(int a, int b, int c, int d, int e, int f, int g, int h, int i, int j, string s) -> int {\n    \
             return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 + i * 9 + j * 10 + string.len(s) * 100\n}\n\
         --main\n    io.print(sum(1, 1, 1, 1, 1, 1, 1, 1, 1, 1, \"abc\"))\n--end\n",
    );
    assert_eq!(out, "355\n");
}

#[test]
fn local_variables_are_isolated() {
    let (out, _, _) = compile_and_run(
        "fn_scopes",
        "--init using io\n\
         f(int x) -> int {\n    int t = x * 10\n    x = 0\n    return t\n}\n\
         g(int x) -> int {\n    int t = x + 1\n    return t\n}\n\
         --main\n    int t = 5\n    int x = 7\n    io.print(f(x))\n    io.print(g(t))\n    io.print(t)\n    io.print(x)\n--end\n",
    );
    // 呼叫端的 t 與 x 不受函數內同名變數或參數修改影響
    assert_eq!(out, "70\n6\n5\n7\n");
}

#[test]
fn main_function_is_not_run_automatically() {
    let (out, _, code) = compile_and_run(
        "fn_main_not_auto",
        "--init using io\nmain {\n    io.print(1)\n}\n--main\n    io.print(2)\n--end\n",
    );
    assert_eq!((out.as_str(), code), ("2\n", 0));
}

#[test]
fn recursion_compiles_to_native_call() {
    // runX v0.0.2 沒有條件判斷，無法寫出會終止的遞迴；這裡驗證遞迴呼叫可以編譯並產生自我呼叫。
    let dir = work_dir("fn_recursion");
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\nloop(int n) -> int {\n    return loop(n + 1)\n}\nstart {\n    io.print(loop(0))\n}\n--main\n--end\n--run start\n",
    )
    .unwrap();
    let out = runxc_in(&dir, &["main.rux", "--emit", "ir"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let ir = text(&out.stdout);
    assert!(ir.contains("fn loop(local.0: i64) -> i64 {"), "{ir}");
    assert!(ir.contains("call loop(%2)"), "{ir}");
}

// ───────────── 函數相關的編譯錯誤 ─────────────

#[test]
fn error_wrong_argument_count() {
    let err = compile_error(
        "err_argc",
        "add(int a, int b) -> int {\n    return a + b\n}\n--run add(1)\n",
    );
    assert!(
        err.contains("error[E0205]") && err.contains("bad.rux:4:7"),
        "{err}"
    );
}

#[test]
fn error_wrong_argument_type() {
    let err = compile_error(
        "err_argtype",
        "add(int a, int b) -> int {\n    return a + b\n}\n--run add(1, \"2\")\n",
    );
    assert!(
        err.contains("error[E0206]") && err.contains("bad.rux:4:14"),
        "{err}"
    );
}

#[test]
fn error_wrong_return_type() {
    let err = compile_error(
        "err_ret",
        "--init using string\nf() -> int {\n    return \"x\"\n}\n--run f\n",
    );
    assert!(
        err.contains("error[E0218]") && err.contains("bad.rux:3:12"),
        "{err}"
    );
    let err = compile_error("err_ret_missing", "f() -> int {\n}\n--run f\n");
    assert!(err.contains("error[E0219]"), "{err}");
}

#[test]
fn error_undefined_function() {
    let err = compile_error("err_undef_fn", "--main\n    nothing(1)\n--end\n");
    assert!(
        err.contains("error[E0221]: cannot find function `nothing` in this program")
            && err.contains("bad.rux:2:5"),
        "{err}"
    );
}

#[test]
fn error_duplicate_function() {
    let err = compile_error("err_dup_fn", "f {\n}\n\nf {\n}\n--run f\n");
    assert!(
        err.contains("error[E0213]") && err.contains("bad.rux:4:1"),
        "{err}"
    );
}

#[test]
fn error_scope_leak() {
    let err = compile_error(
        "err_scope",
        "f {\n    int secret = 1\n}\n--main\n    f()\n    int x = secret\n--end\n",
    );
    assert!(
        err.contains("error[E0207]") && err.contains("bad.rux:6:13"),
        "{err}"
    );
}

// ───────────── --run / --main ─────────────

#[test]
fn multiple_runs_execute_in_source_order() {
    let (out, _, _) = compile_and_run(
        "run_order",
        "--init using io\n--init using shell\n\nmain {\n    io.print(6)\n}\n\n--run main\n\n--run shell(\"echo 5\")\n\n--main\n    int a = 100\n    int b = 200\n    io.print(a + b * 2)\n--end\n\n--run main\n",
    );
    assert_eq!(out, "6\n5\n500\n6\n");
}

#[test]
fn legacy_run_block_still_works_with_warning() {
    let dir = work_dir("legacy_run");
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\n--run\n    int a = 100\n    int b = 200\n    io.print(a + b * 2)\n--end\n",
    )
    .unwrap();
    let exe = dir.join(exe_name("main"));
    let out = runxc_in(&dir, &["main.rux", "-o", exe.to_str().unwrap()]);
    assert!(out.status.success());
    let err = text(&out.stderr);
    assert!(
        err.contains("warning[W0001]") && err.contains("--main"),
        "{err}"
    );
    assert_eq!(text(&run_native(&exe).stdout), "500\n");
}

#[test]
fn only_one_main_block() {
    let err = compile_error("two_mains", "--main\n--end\n--main\n--end\n");
    assert!(
        err.contains("error[E0106]") && err.contains("bad.rux:3:1"),
        "{err}"
    );
}

// ───────────── Shell ─────────────

#[test]
fn shell_echo() {
    let (out, _, code) = compile_and_run(
        "shell_echo",
        "--init using shell\n--run shell(\"echo Hello\")\n",
    );
    assert_eq!((out.as_str(), code), ("Hello\n", 0));
}

#[test]
fn shell_failure_stops_program_with_its_exit_code() {
    let (out, _, code) = compile_and_run(
        "shell_fail",
        "--init using io\n--init using shell\n--run shell(\"exit 7\")\n--main\n    io.print(\"not reached\")\n--end\n",
    );
    assert_eq!((out.as_str(), code), ("", 7));
}

#[test]
fn shell_returns_exit_code_and_passes_stderr() {
    let (out, err, code) = compile_and_run(
        "shell_code",
        "--init using io\n--init using shell\n--main\n    int c = shell(\"exit 3\")\n    io.print(c)\n    int d = shell(\"echo to-stderr 1>&2\")\n    io.print(d)\n--end\n",
    );
    assert_eq!((out.as_str(), code), ("3\n0\n", 0));
    assert!(err.contains("to-stderr"), "stderr: {err:?}");
}

#[test]
fn shell_unknown_command_reports_failure() {
    let (_, _, code) = compile_and_run(
        "shell_unknown",
        "--init using shell\n--run shell(\"runx_no_such_command_xyz\")\n",
    );
    // Windows cmd.exe 回傳 1（9009 以下由 cmd 決定），/bin/sh 回傳 127
    assert_ne!(code, 0);
}

#[test]
fn shell_is_not_executed_at_compile_time() {
    let dir = work_dir("shell_compile_time");
    let marker = dir.join("marker.txt");
    let cmd = "echo x > marker.txt";
    std::fs::write(
        dir.join("main.rux"),
        format!("--init using shell\n--run shell(\"{cmd}\")\n"),
    )
    .unwrap();
    let exe = dir.join(exe_name("main"));
    let out = runxc_in(&dir, &["main.rux", "-o", exe.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(!marker.exists(), "編譯期間不應執行 Shell 指令");
    let run = Command::new(&exe).current_dir(&dir).output();
    let _ = run; // 防毒掃描時可能暫時無法啟動；執行結果另由其他測試驗證
}

#[cfg(windows)]
#[test]
fn shell_unicode_on_windows() {
    // 指令以 UTF-16 傳給 CreateProcessW：中文目錄名稱、檔名與內容都必須正確。
    let dir = work_dir("shell_unicode");
    std::fs::write(
        dir.join("main.rux"),
        "--init using shell
--run shell(\"mkdir 測試目錄 && (echo ok)> 測試目錄\\\\檔案.txt && type 測試目錄\\\\檔案.txt\")
",
    )
    .unwrap();
    let exe = dir.join(exe_name("main"));
    let out = runxc_in(&dir, &["main.rux", "-o", exe.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let start = Instant::now();
    let run = loop {
        match Command::new(&exe).current_dir(&dir).output() {
            Ok(o) => break o,
            Err(_) if start.elapsed() < Duration::from_secs(90) => {
                std::thread::sleep(Duration::from_millis(500))
            }
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(
        (text(&run.stdout).as_str(), run.status.code()),
        (
            "ok
",
            Some(0)
        )
    );
    assert!(dir.join("測試目錄").join("檔案.txt").is_file());
}

// ───────────── 執行檔體積與無用程式碼移除 ─────────────

fn object_symbols(name: &str, source: &str, target: &str) -> (Vec<String>, Vec<u8>) {
    let dir = work_dir(name);
    std::fs::write(dir.join("main.rux"), source).unwrap();
    let out = runxc_in(
        &dir,
        &[
            "main.rux", "--target", target, "--emit", "obj", "-o", "main.o",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let bytes = std::fs::read(dir.join("main.o")).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let names = file
        .symbols()
        .filter_map(|s| s.name().ok().map(String::from))
        .collect();
    (names, bytes)
}

#[test]
fn unused_functions_and_shell_runtime_are_removed() {
    let src = "--init using io\n--init using shell\nunused(int a) -> int {\n    return a\n}\nused {\n    io.print(\"hi\")\n}\n--run used\n";
    for target in ["x86_64-windows", "x86_64-linux", "aarch64-linux"] {
        let (names, _) = object_symbols(&format!("dce_{target}"), src, target);
        assert!(
            names.iter().any(|n| n.contains("_used")),
            "{target}: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.contains("unused")),
            "{target}: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.contains("shell")
                || n.contains("CreateProcess")
                || n.contains("syscall")),
            "{target}：沒有使用 shell 時不應引入 Shell 執行期：{names:?}"
        );
        assert!(
            !names.iter().any(|n| n.contains("print_i64")),
            "{target}: {names:?}"
        );
    }
    let (names, _) = object_symbols(
        "dce_shell_used",
        "--init using shell\n--run shell(\"echo\")\n",
        "x86_64-windows",
    );
    assert!(names.iter().any(|n| n == "CreateProcessW"), "{names:?}");
}

// ───────────── 跨架構產物 ─────────────

#[test]
fn acceptance_objects_for_all_targets() {
    for (target, format, arch, entry) in [
        (
            "x86_64-windows",
            BinaryFormat::Coff,
            Architecture::X86_64,
            "runx_entry",
        ),
        (
            "aarch64-windows",
            BinaryFormat::Coff,
            Architecture::Aarch64,
            "runx_entry",
        ),
        (
            "x86_64-linux",
            BinaryFormat::Elf,
            Architecture::X86_64,
            "_start",
        ),
        (
            "aarch64-linux",
            BinaryFormat::Elf,
            Architecture::Aarch64,
            "_start",
        ),
        (
            "x86_64-macos",
            BinaryFormat::MachO,
            Architecture::X86_64,
            "_main",
        ),
        (
            "aarch64-macos",
            BinaryFormat::MachO,
            Architecture::Aarch64,
            "_main",
        ),
    ] {
        let (names, bytes) = object_symbols(&format!("accept_{target}"), ACCEPTANCE, target);
        let file = object::File::parse(&*bytes).unwrap();
        assert_eq!(file.format(), format, "{target}");
        assert_eq!(file.architecture(), arch, "{target}");
        assert!(names.iter().any(|n| n == entry), "{target}: {names:?}");
        assert!(
            names
                .iter()
                .any(|n| n.contains("__runx_fn") && n.ends_with("_add")),
            "{target}: {names:?}"
        );
        assert!(
            names.iter().any(|n| n.ends_with("__runx_shell")),
            "{target}: {names:?}"
        );
    }
}

#[test]
fn acceptance_links_for_windows_and_linux_on_both_arches() {
    let dir = work_dir("accept_link");
    std::fs::write(dir.join("main.rux"), ACCEPTANCE).unwrap();
    let mut targets = vec![
        ("x86_64-linux", Architecture::X86_64),
        ("aarch64-linux", Architecture::Aarch64),
    ];
    if cfg!(windows) {
        targets.push(("x86_64-windows", Architecture::X86_64));
        targets.push(("aarch64-windows", Architecture::Aarch64));
    }
    for (target, arch) in targets {
        let out_name = format!("main-{target}.bin");
        let out = runxc_in(&dir, &["main.rux", "--target", target, "-o", &out_name]);
        let err = text(&out.stderr);
        if !out.status.success() && err.contains("no linker found") {
            eprintln!("略過 {target}：{err}");
            continue;
        }
        assert!(out.status.success(), "{target}: {err}");
        let bytes = std::fs::read(dir.join(&out_name)).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        assert_eq!(file.architecture(), arch, "{target}");
        assert_eq!(file.kind(), object::ObjectKind::Executable, "{target}");
    }
}

// ───────────── 專案系統（runx.toml）與 CLI ─────────────

fn manifest(auto_run: bool, extra: &str) -> String {
    format!(
        "[project]\nname = \"App\"\nversion = \"0.0.1\"\nentry = \"main.rux\"\n\n[build]\ntarget = \"native\"\noutput = \"out/{}\"\noptimization = 2\nauto_run = {auto_run}\n{extra}",
        exe_name("app")
    )
}

const PROGRAM: &str = "--init using io\n--main\n    io.print(\"program ran\")\n--end\n";

fn project(name: &str, auto_run: bool) -> PathBuf {
    let dir = work_dir(name);
    std::fs::write(dir.join("runx.toml"), manifest(auto_run, "")).unwrap();
    std::fs::write(dir.join("main.rux"), PROGRAM).unwrap();
    dir
}

#[test]
fn new_creates_project_and_it_builds() {
    let dir = work_dir("cli_new");
    let out = runxc_in(&dir, &["new", "HelloWorld"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let proj = dir.join("HelloWorld");
    let mut files: Vec<String> = std::fs::read_dir(&proj)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, vec!["main.rux", "runx.toml"]);
    let toml = std::fs::read_to_string(proj.join("runx.toml")).unwrap();
    assert!(toml.contains("auto_run = false"), "{toml}");
    let src = std::fs::read_to_string(proj.join("main.rux")).unwrap();
    assert!(src.contains("--main") && src.contains("--end"));
    // 不能覆蓋已存在的目錄
    let again = runxc_in(&dir, &["new", "HelloWorld"]);
    assert_eq!(again.status.code(), Some(1));
    // 新專案預設不自動執行
    let build = runxc_in(&proj, &["build"]);
    assert!(build.status.success(), "{}", text(&build.stderr));
    assert!(!text(&build.stdout).contains("Hello, runX!"));
    let run = runxc_in(&proj, &["run"]);
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!(text(&run.stdout), "Hello, runX!\n");
}

#[test]
fn init_does_not_overwrite() {
    let dir = work_dir("cli_init");
    std::fs::write(dir.join("main.rux"), PROGRAM).unwrap();
    let out = runxc_in(&dir, &["init"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        std::fs::read_to_string(dir.join("main.rux")).unwrap(),
        PROGRAM
    );
    assert!(dir.join("runx.toml").exists());
    std::fs::write(dir.join("runx.toml"), "# mine\n[project]\nname = \"x\"\n").unwrap();
    let out = runxc_in(&dir, &["init"]);
    assert!(out.status.success());
    assert_eq!(
        std::fs::read_to_string(dir.join("runx.toml")).unwrap(),
        "# mine\n[project]\nname = \"x\"\n"
    );
}

#[test]
fn build_with_auto_run_true_runs_program() {
    let dir = project("auto_run_true", true);
    let out = runxc_in(&dir, &["build"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "program ran\n");
    assert!(dir.join("out").join(exe_name("app")).exists());
    let record =
        std::fs::read_to_string(dir.join("out").join(format!("{}.sha256", exe_name("app"))))
            .unwrap();
    assert!(record.contains("generated by runxc"), "{record}");
}

#[test]
fn build_with_auto_run_false_does_not_run() {
    let dir = project("auto_run_false", false);
    let out = runxc_in(&dir, &["build"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "");
    assert!(dir.join("out").join(exe_name("app")).exists());
}

#[test]
fn no_run_overrides_auto_run() {
    let dir = project("no_run", true);
    let out = runxc_in(&dir, &["build", "--no-run"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "");
}

#[test]
fn run_forces_execution_and_passes_exit_code() {
    let dir = project("run_exit_code", false);
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\n--init using shell\n--main\n    io.print(\"before\")\n--end\n--run shell(\"exit 5\")\n",
    )
    .unwrap();
    let out = runxc_in(&dir, &["run"]);
    assert_eq!(text(&out.stdout), "before\n");
    assert_eq!(out.status.code(), Some(5), "{}", text(&out.stderr));
}

#[test]
fn failed_build_never_runs_old_executable() {
    let dir = project("no_stale_run", true);
    let ok = runxc_in(&dir, &["build"]);
    assert_eq!(text(&ok.stdout), "program ran\n");
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\n--main\n    io.print(oops)\n--end\n",
    )
    .unwrap();
    let out = runxc_in(&dir, &["build"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "", "編譯失敗時不得執行舊的產物");
    assert!(text(&out.stderr).contains("E0207"));
    let out = runxc_in(&dir, &["run"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "");
}

#[test]
fn cross_target_build_is_not_run() {
    let dir = project("cross_no_run", true);
    let other = if cfg!(windows) {
        "aarch64-linux"
    } else {
        "x86_64-windows"
    };
    let out = runxc_in(&dir, &["build", "--target", other]);
    let err = text(&out.stderr);
    if err.contains("no linker found") {
        eprintln!("略過：{err}");
        return;
    }
    assert!(out.status.success(), "{err}");
    assert_eq!(text(&out.stdout), "");
    assert!(err.contains("Not running"), "{err}");
    let out = runxc_in(&dir, &["run", "--target", other]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn clean_removes_only_generated_artifacts() {
    let dir = project("clean", false);
    assert!(runxc_in(&dir, &["build"]).status.success());
    let exe = dir.join("out").join(exe_name("app"));
    assert!(exe.exists());
    std::fs::write(dir.join("notes.txt"), "keep me").unwrap();
    let out = runxc_in(&dir, &["clean"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!exe.exists());
    assert!(!dir.join("out").exists(), "空的輸出目錄應一併移除");
    assert!(
        dir.join("main.rux").exists()
            && dir.join("runx.toml").exists()
            && dir.join("notes.txt").exists()
    );
    // 沒有建置紀錄的檔案不會被刪除
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(&exe, "user file").unwrap();
    let out = runxc_in(&dir, &["clean"]);
    assert!(out.status.success());
    assert!(exe.exists(), "沒有 runxc 紀錄的檔案不得刪除");
}

#[test]
fn manifest_errors_are_reported() {
    let dir = work_dir("bad_manifest");
    std::fs::write(dir.join("main.rux"), PROGRAM).unwrap();
    std::fs::write(dir.join("runx.toml"), manifest(false, "turbo = true\n")).unwrap();
    let out = runxc_in(&dir, &["build"]);
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(err.contains("turbo") && err.contains("runx.toml:"), "{err}");
    std::fs::write(
        dir.join("runx.toml"),
        "[project]\nname = \"a\"\n[build]\noptimization = 9\n",
    )
    .unwrap();
    let err = text(&runxc_in(&dir, &["build"]).stderr);
    assert!(err.contains("optimization"), "{err}");
}

#[test]
fn optimization_levels_change_generated_code() {
    let dir = work_dir("opt_levels");
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\nf(int a) -> int {\n    int b = a * 2\n    int c = b * 2\n    return c + 0 * a\n}\n--run f(1)\n--main\n    io.print(f(3) * 4 + 0)\n--end\n",
    )
    .unwrap();
    let mut sizes = Vec::new();
    for level in ["0", "2"] {
        let out = runxc_in(
            &dir,
            &[
                "main.rux",
                "-O",
                level,
                "--emit",
                "obj",
                "-o",
                &format!("o{level}.o"),
            ],
        );
        assert!(out.status.success());
        sizes.push(std::fs::read(dir.join(format!("o{level}.o"))).unwrap());
    }
    assert_ne!(sizes[0], sizes[1], "不同最佳化等級應產生不同的機器碼");
    assert!(runxc_in(&dir, &["main.rux", "-O", "3"]).status.code() == Some(2));
}

#[test]
fn check_json_reports_diagnostics() {
    let dir = work_dir("check_json");
    std::fs::write(dir.join("a.rux"), "--run\n    x = 1\n--end\n").unwrap();
    let out = runxc_in(&dir, &["check", "a.rux", "--message-format", "json"]);
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let d = &v["diagnostics"];
    let codes: Vec<&str> = d
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"E0207") && codes.contains(&"W0001"), "{v}");
    let e = d
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["code"] == "E0207")
        .unwrap();
    assert_eq!(
        (e["line"].as_u64(), e["column"].as_u64()),
        (Some(2), Some(5))
    );
    std::fs::write(dir.join("b.rux"), PROGRAM).unwrap();
    let out = runxc_in(&dir, &["check", "b.rux", "--message-format", "json"]);
    assert!(out.status.success());
}

#[test]
fn single_file_mode_never_runs() {
    let dir = work_dir("single_no_run");
    std::fs::write(dir.join("main.rux"), PROGRAM).unwrap();
    let out = runxc_in(&dir, &["main.rux", "-o", &exe_name("main")]);
    assert!(out.status.success());
    assert_eq!(text(&out.stdout), "");
    assert!(runxc_in(&dir, &["main.rux", "--no-run"]).status.code() == Some(1));
}
