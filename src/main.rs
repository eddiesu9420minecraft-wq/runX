//! runxc：runX 編譯器命令列工具。

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use runx::codegen::{self, OptLevel};
use runx::project::{self, MANIFEST, Project};
use runx::target::{ALL_TARGETS, Target};
use runx::{Diagnostic, VERSION, artifact, linker};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Emit {
    Exe,
    Obj,
    Ir,
}

/// 命令執行結果：成功（附帶要傳回的結束碼）或錯誤訊息。
type CmdResult = Result<i32, String>;

fn help() -> String {
    format!(
        "runxc {VERSION} — runX 語言的 AOT 原生編譯器

用法：
    runxc <輸入檔.rux> [選項]         編譯單一檔案（不會自動執行）
    runxc new <名稱>                   建立新專案（main.rux + runx.toml）
    runxc init                         在目前目錄建立專案（不覆蓋既有檔案）
    runxc build [--no-run] [選項]      依 runx.toml 建置；auto_run = true 時會執行
    runxc run [選項]                   建置並執行（不論 auto_run）
    runxc clean                        刪除 runxc 產生的建置產物
    runxc check [輸入檔.rux] [--message-format json]
                                       只檢查錯誤，不產生程式碼

選項：
    -o, --output <路徑>    輸出檔案路徑（單檔模式；預設：與輸入檔同名）
        --target <目標>    編譯目標（預設：目前平台；專案模式會覆蓋 build.target）
        --emit <種類>      輸出種類：exe（預設）、obj（目的檔）、ir（runX IR）（單檔模式）
        --linker <程式>    指定連結器（link.exe、lld-link、ld.lld、rust-lld、cc …）
    -O <等級>              最佳化等級 0、1、2（Cranelift none / speed / speed_and_size）
        --no-run           build：只編譯，不執行（覆蓋 auto_run）
    -h, --help             顯示此說明
    -V, --version          顯示版本

支援的目標：
    {}

範例：
    runxc main.rux -o main.exe
    runxc new HelloWorld
    runxc build --no-run
    runxc main.rux --target aarch64-linux --emit obj -o main.o
",
        ALL_TARGETS.join("\n    ")
    )
}

/// 共用選項。
#[derive(Default)]
struct Opts {
    positional: Vec<String>,
    output: Option<PathBuf>,
    target: Option<Target>,
    emit: Option<Emit>,
    linker: Option<String>,
    opt: Option<u8>,
    no_run: bool,
    json: bool,
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("選項 `{name}` 需要一個值"))
        };
        match arg.as_str() {
            "-o" | "--output" => o.output = Some(PathBuf::from(value(arg)?)),
            "--target" => o.target = Some(value(arg)?.parse::<Target>()?),
            "--emit" => {
                o.emit = Some(match value(arg)?.as_str() {
                    "exe" => Emit::Exe,
                    "obj" => Emit::Obj,
                    "ir" => Emit::Ir,
                    other => return Err(format!("未知的輸出種類 `{other}`（可用：exe、obj、ir）")),
                })
            }
            "--linker" => o.linker = Some(value(arg)?),
            "-O" | "--opt-level" => {
                let v = value(arg)?;
                o.opt = Some(
                    v.parse::<u8>()
                        .ok()
                        .filter(|n| *n <= 2)
                        .ok_or_else(|| format!("最佳化等級 `{v}` 無效（可用：0、1、2）"))?,
                );
            }
            s if s.starts_with("-O") && s.len() == 3 => {
                o.opt = Some(
                    s[2..]
                        .parse::<u8>()
                        .ok()
                        .filter(|n| *n <= 2)
                        .ok_or_else(|| format!("最佳化等級 `{s}` 無效（可用：-O0、-O1、-O2）"))?,
                );
            }
            "--no-run" => o.no_run = true,
            "--message-format" => match value(arg)?.as_str() {
                "json" => o.json = true,
                "human" => o.json = false,
                other => return Err(format!("未知的訊息格式 `{other}`（可用：human、json）")),
            },
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("未知的選項 `{s}`（使用 --help 查看說明）"));
            }
            s => o.positional.push(s.to_string()),
        }
    }
    Ok(o)
}

fn print_diagnostics(diags: &[Diagnostic], file: &str, source: &str) {
    for d in diags {
        eprintln!("{}", d.render(file, source));
    }
}

/// 編譯原始碼為目的檔位元組；印出警告與錯誤。
fn compile_file(src: &Path, target: Target, opt: OptLevel) -> Result<Vec<u8>, String> {
    let source =
        std::fs::read_to_string(src).map_err(|e| format!("無法讀取 `{}`：{e}", src.display()))?;
    let file = src.display().to_string();
    match runx::compile(&source) {
        Ok(c) => {
            print_diagnostics(&c.warnings, &file, &source);
            codegen::compile_object(&c.ir, target, opt)
        }
        Err(diags) => {
            print_diagnostics(&diags, &file, &source);
            let n = diags.iter().filter(|d| d.is_error()).count();
            Err(format!("編譯失敗：共 {n} 個錯誤"))
        }
    }
}

fn temp_object(target: Target) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "runxc-{}-{stamp}{}",
        std::process::id(),
        target.obj_suffix()
    ))
}

/// 連結並驗證執行檔；回傳產物的 SHA-256。
fn link_and_verify(
    object: Vec<u8>,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
) -> Result<String, String> {
    let obj_path = temp_object(target);
    std::fs::write(&obj_path, object).map_err(|e| format!("無法寫入暫存目的檔：{e}"))?;
    let result = linker::link(&obj_path, exe, target, linker);
    let _ = std::fs::remove_file(&obj_path);
    result?;
    artifact::check_integrity(exe, target, None)?;
    let bytes = std::fs::read(exe).map_err(|e| format!("無法讀取 `{}`：{e}", exe.display()))?;
    Ok(artifact::sha256_hex(&bytes))
}

// ───────────── 單檔模式（v0.0.1 相容） ─────────────

fn cmd_single(o: Opts) -> CmdResult {
    if o.no_run {
        return Err("`--no-run` 只能用於 `runxc build`".into());
    }
    let [input] = o.positional.as_slice() else {
        return Err(if o.positional.is_empty() {
            "缺少輸入檔（使用 --help 查看說明）".into()
        } else {
            "只能指定一個輸入檔".into()
        });
    };
    let input = PathBuf::from(input);
    if input.extension().and_then(|e| e.to_str()) != Some("rux") {
        return Err(format!("輸入檔 `{}` 的副檔名必須是 .rux", input.display()));
    }
    let target = match o.target {
        Some(t) => t,
        None => Target::host().ok_or("無法判斷目前平台，請以 --target 指定")?,
    };
    let opt = OptLevel::from_level(o.opt.unwrap_or(1)).unwrap();
    let emit = o.emit.unwrap_or(Emit::Exe);

    if emit == Emit::Ir {
        let source = std::fs::read_to_string(&input)
            .map_err(|e| format!("無法讀取 `{}`：{e}", input.display()))?;
        let c = runx::compile(&source).map_err(|d| {
            print_diagnostics(&d, &input.display().to_string(), &source);
            format!(
                "編譯失敗：共 {} 個錯誤",
                d.iter().filter(|d| d.is_error()).count()
            )
        })?;
        print_diagnostics(&c.warnings, &input.display().to_string(), &source);
        match &o.output {
            Some(p) => std::fs::write(p, c.ir.to_string())
                .map_err(|e| format!("無法寫入 `{}`：{e}", p.display()))?,
            None => print!("{}", c.ir),
        }
        return Ok(0);
    }

    let object = compile_file(&input, target, opt)?;
    let stem = input
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    if emit == Emit::Obj {
        let out = o
            .output
            .unwrap_or_else(|| input.with_file_name(format!("{stem}{}", target.obj_suffix())));
        std::fs::write(&out, object).map_err(|e| format!("無法寫入 `{}`：{e}", out.display()))?;
        return Ok(0);
    }
    let exe = o
        .output
        .unwrap_or_else(|| input.with_file_name(format!("{stem}{}", target.exe_suffix())));
    link_and_verify(object, &exe, target, o.linker.as_deref())?;
    Ok(0)
}

// ───────────── 專案模式 ─────────────

fn current_dir() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|e| format!("無法取得目前目錄：{e}"))
}

fn load_project() -> Result<Project, String> {
    let cwd = current_dir()?;
    let manifest = project::find_manifest(&cwd).ok_or_else(|| {
        format!(
            "在 `{}` 及其上層目錄找不到 {MANIFEST}（可用 `runxc init` 建立）",
            cwd.display()
        )
    })?;
    project::load(&manifest)
}

fn cmd_new(o: Opts) -> CmdResult {
    let [name] = o.positional.as_slice() else {
        return Err("用法：runxc new <專案名稱>".into());
    };
    project::validate_new_name(name)?;
    let dir = current_dir()?.join(name);
    if dir.exists() {
        return Err(format!("`{}` 已經存在，未做任何變更", dir.display()));
    }
    std::fs::create_dir(&dir).map_err(|e| format!("無法建立 `{}`：{e}", dir.display()))?;
    std::fs::write(dir.join("main.rux"), project::template_source(name))
        .and_then(|_| std::fs::write(dir.join(MANIFEST), project::template_manifest(name)))
        .map_err(|e| format!("無法寫入專案檔案：{e}"))?;
    println!(
        "已建立專案 `{name}`：\n  {name}/main.rux\n  {name}/{MANIFEST}\n\n下一步：\n  cd {name}\n  runxc run"
    );
    Ok(0)
}

fn cmd_init(o: Opts) -> CmdResult {
    if !o.positional.is_empty() {
        return Err("用法：runxc init（在目前目錄建立專案）".into());
    }
    let dir = current_dir()?;
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "app".into());
    let (src, manifest) = (dir.join("main.rux"), dir.join(MANIFEST));
    let mut created = Vec::new();
    if manifest.exists() {
        println!("已存在 {MANIFEST}，保留不變");
    } else {
        std::fs::write(&manifest, project::template_manifest(&name))
            .map_err(|e| format!("無法寫入 {MANIFEST}：{e}"))?;
        created.push(MANIFEST);
    }
    if src.exists() {
        println!("已存在 main.rux，保留不變");
    } else if !manifest_entry_exists(&manifest) {
        std::fs::write(&src, project::template_source(&name))
            .map_err(|e| format!("無法寫入 main.rux：{e}"))?;
        created.push("main.rux");
    }
    if created.is_empty() {
        println!("沒有建立任何檔案");
    } else {
        println!("已在 `{}` 建立：{}", dir.display(), created.join("、"));
    }
    Ok(0)
}

/// 既有的 runx.toml 指定了另一個存在的入口檔時，不再建立 main.rux。
fn manifest_entry_exists(manifest: &Path) -> bool {
    project::load(manifest).is_ok_and(|p| p.entry.exists())
}

fn cmd_build(o: Opts, force_run: bool) -> CmdResult {
    if o.emit.is_some() || o.output.is_some() || !o.positional.is_empty() {
        return Err("專案模式不接受輸入檔、-o 或 --emit；請在 runx.toml 中設定".into());
    }
    if force_run && o.no_run {
        return Err("`runxc run` 不能與 --no-run 一起使用".into());
    }
    let mut p = load_project()?;
    if let Some(t) = o.target {
        p.target = t;
    }
    if let Some(level) = o.opt {
        p.opt_level = level;
    }

    let started = Instant::now();
    eprintln!(
        "   建置 {} v{}（{}，-O{}）",
        p.name, p.version, p.target, p.opt_level
    );
    // 編譯失敗時直接回傳錯誤：絕不執行舊的產物。
    let object = compile_file(&p.entry, p.target, p.opt())?;
    if let Some(dir) = p.output.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("無法建立 `{}`：{e}", dir.display()))?;
    }
    let hash = link_and_verify(object, &p.output, p.target, o.linker.as_deref())?;
    artifact::write_record(&p.output, &hash).map_err(|e| format!("無法寫入 SHA-256 紀錄：{e}"))?;
    let size = std::fs::metadata(&p.output).map(|m| m.len()).unwrap_or(0);
    eprintln!(
        "   完成 {}（{size} bytes，{:.0} ms）\n   SHA-256 {hash}",
        p.output.display(),
        started.elapsed().as_secs_f64() * 1000.0
    );

    let run = if force_run {
        true
    } else {
        p.auto_run && !o.no_run
    };
    if !run {
        return Ok(0);
    }
    if Target::host() != Some(p.target) {
        let msg = format!(
            "產物的目標是 {}，無法在目前平台（{}）執行，因此不會啟動",
            p.target,
            Target::host()
                .map(|t| t.to_string())
                .unwrap_or_else(|| "未知".into())
        );
        if force_run {
            return Err(msg);
        }
        eprintln!("   注意：{msg}");
        return Ok(0);
    }
    eprintln!("   執行 {}", p.output.display());
    artifact::run(&p.output, p.target, Some(&hash))
}

fn cmd_clean(o: Opts) -> CmdResult {
    if !o.positional.is_empty() {
        return Err("用法：runxc clean".into());
    }
    let p = load_project()?;
    let exe = &p.output;
    let record = artifact::record_path(exe);
    let root = std::fs::canonicalize(&p.root).map_err(|e| format!("無法解析專案目錄：{e}"))?;
    let inside = |path: &Path| {
        path.parent()
            .and_then(|d| std::fs::canonicalize(d).ok())
            .is_some_and(|d| d.starts_with(&root))
    };
    let Some((hash, name)) = artifact::read_record(exe) else {
        println!(
            "沒有可清除的產物（找不到 runxc 的建置紀錄 `{}`）",
            record.display()
        );
        return Ok(0);
    };
    if !inside(exe) {
        return Err(format!(
            "`{}` 不在專案目錄內，為安全起見不予刪除",
            exe.display()
        ));
    }
    if exe
        .file_name()
        .map(|n| n.to_string_lossy() != name)
        .unwrap_or(true)
    {
        return Err(format!(
            "建置紀錄與 build.output 不一致，未刪除任何檔案（紀錄：{name}）"
        ));
    }
    let mut removed = Vec::new();
    if exe.exists() {
        let bytes = std::fs::read(exe).map_err(|e| format!("無法讀取 `{}`：{e}", exe.display()))?;
        if artifact::sha256_hex(&bytes) != hash {
            return Err(format!(
                "`{}` 與建置紀錄的 SHA-256 不符（可能已被修改或替換），為安全起見不予刪除",
                exe.display()
            ));
        }
        std::fs::remove_file(exe).map_err(|e| format!("無法刪除 `{}`：{e}", exe.display()))?;
        removed.push(exe.display().to_string());
    }
    std::fs::remove_file(&record).map_err(|e| format!("無法刪除 `{}`：{e}", record.display()))?;
    removed.push(record.display().to_string());
    // 輸出目錄若已清空且位於專案內（且不是專案根目錄），一併移除。
    if let Some(dir) = exe.parent() {
        let is_root = std::fs::canonicalize(dir).is_ok_and(|d| d == root);
        if !is_root && inside(dir) && std::fs::remove_dir(dir).is_ok() {
            removed.push(dir.display().to_string());
        }
    }
    for r in removed {
        println!("已刪除 {r}");
    }
    Ok(0)
}

fn json_escape(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn cmd_check(o: Opts) -> CmdResult {
    let src = match o.positional.as_slice() {
        [f] => PathBuf::from(f),
        [] => {
            let p = load_project();
            match p {
                Ok(p) => p.entry,
                Err(e) if o.json => {
                    // 讓編輯器也能顯示 runx.toml 的錯誤
                    println!(
                        "{{\"diagnostics\":[{{\"file\":{},\"severity\":\"error\",\"code\":\"E0300\",\"message\":{},\"line\":1,\"column\":1,\"length\":1}}]}}",
                        json_escape(MANIFEST),
                        json_escape(&e)
                    );
                    return Ok(1);
                }
                Err(e) => return Err(e),
            }
        }
        _ => return Err("用法：runxc check [輸入檔.rux]".into()),
    };
    let source =
        std::fs::read_to_string(&src).map_err(|e| format!("無法讀取 `{}`：{e}", src.display()))?;
    let file = src.display().to_string();
    let (diags, ok) = match runx::compile(&source) {
        Ok(c) => (c.warnings, true),
        Err(d) => (d, false),
    };
    if o.json {
        let items: Vec<String> = diags
            .iter()
            .map(|d| {
                format!(
                    "{{\"file\":{},\"severity\":\"{}\",\"code\":\"{}\",\"message\":{},\"line\":{},\"column\":{},\"length\":{}}}",
                    json_escape(&file),
                    d.level(),
                    d.code,
                    json_escape(&d.message),
                    d.span.line,
                    d.span.col,
                    d.span.len
                )
            })
            .collect();
        println!("{{\"diagnostics\":[{}]}}", items.join(","));
    } else {
        print_diagnostics(&diags, &file, &source);
        if ok {
            eprintln!("檢查完成：沒有錯誤");
        }
    }
    if ok {
        Ok(0)
    } else {
        let n = diags.iter().filter(|d| d.is_error()).count();
        if o.json {
            Ok(1)
        } else {
            Err(format!("檢查失敗：共 {n} 個錯誤"))
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", help());
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("runxc {VERSION} (runX v{VERSION}, backend: Cranelift)");
        return ExitCode::SUCCESS;
    }
    let (cmd, rest) = match args.first().map(String::as_str) {
        Some(c @ ("new" | "init" | "build" | "run" | "clean" | "check")) => (c, &args[1..]),
        _ => ("", &args[..]),
    };
    let opts = match parse_opts(rest) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("runxc: 錯誤：{e}");
            return ExitCode::from(2);
        }
    };
    let result = match cmd {
        "new" => cmd_new(opts),
        "init" => cmd_init(opts),
        "build" => cmd_build(opts, false),
        "run" => cmd_build(opts, true),
        "clean" => cmd_clean(opts),
        "check" => cmd_check(opts),
        _ if opts.positional.is_empty() => {
            eprintln!("runxc: 錯誤：缺少輸入檔（使用 --help 查看說明）");
            return ExitCode::from(2);
        }
        _ => cmd_single(opts),
    };
    match result {
        // 傳遞被執行程式的完整結束碼（Windows 上可能超過 255）。
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("runxc: 錯誤：{e}");
            ExitCode::FAILURE
        }
    }
}
