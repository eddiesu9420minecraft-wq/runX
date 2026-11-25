//! runxc：runX 編譯器命令列工具。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use runx::target::{ALL_TARGETS, Target};
use runx::{VERSION, codegen, compile_to_ir, linker};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Emit {
    Exe,
    Obj,
    Ir,
}

struct Options {
    input: PathBuf,
    output: Option<PathBuf>,
    target: Target,
    emit: Emit,
    linker: Option<String>,
}

fn help() -> String {
    format!(
        "runxc {VERSION} — runX 語言的 AOT 原生編譯器

用法：
    runxc <輸入檔.rux> [選項]

選項：
    -o, --output <路徑>    輸出檔案路徑（預設：與輸入檔同名）
        --target <目標>    編譯目標（預設：目前平台）
        --emit <種類>      輸出種類：exe（預設）、obj（目的檔）、ir（runX IR）
        --linker <程式>    指定連結器（link.exe、lld-link、ld.lld、rust-lld、cc …）
    -h, --help             顯示此說明
    -V, --version          顯示版本

支援的目標：
    {}

範例：
    runxc main.rux -o main.exe
    runxc main.rux --target aarch64-linux --emit obj -o main.o
",
        ALL_TARGETS.join("\n    ")
    )
}

fn parse_args(args: &[String]) -> Result<Option<Options>, String> {
    let mut input = None;
    let mut output = None;
    let mut target = None;
    let mut emit = Emit::Exe;
    let mut linker = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("選項 `{name}` 需要一個值"))
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{}", help());
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("runxc {VERSION} (runX v{VERSION}, backend: Cranelift)");
                return Ok(None);
            }
            "-o" | "--output" => output = Some(PathBuf::from(value(arg)?)),
            "--target" => target = Some(value(arg)?.parse::<Target>()?),
            "--emit" => {
                emit = match value(arg)?.as_str() {
                    "exe" => Emit::Exe,
                    "obj" => Emit::Obj,
                    "ir" => Emit::Ir,
                    other => return Err(format!("未知的輸出種類 `{other}`（可用：exe、obj、ir）")),
                }
            }
            "--linker" => linker = Some(value(arg)?),
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("未知的選項 `{s}`（使用 --help 查看說明）"));
            }
            s => {
                if input.replace(PathBuf::from(s)).is_some() {
                    return Err("只能指定一個輸入檔".into());
                }
            }
        }
    }
    let input = input.ok_or("缺少輸入檔（使用 --help 查看說明）")?;
    let target = match target {
        Some(t) => t,
        None => Target::host().ok_or("無法判斷目前平台，請以 --target 指定")?,
    };
    Ok(Some(Options {
        input,
        output,
        target,
        emit,
        linker,
    }))
}

fn default_output(input: &Path, suffix: &str) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    input.with_file_name(format!("{stem}{suffix}"))
}

fn run(opts: Options) -> Result<(), String> {
    if opts.input.extension().and_then(|e| e.to_str()) != Some("rux") {
        return Err(format!(
            "輸入檔 `{}` 的副檔名必須是 .rux",
            opts.input.display()
        ));
    }
    let source = std::fs::read_to_string(&opts.input)
        .map_err(|e| format!("無法讀取 `{}`：{e}", opts.input.display()))?;
    let file_name = opts.input.display().to_string();

    let ir = match compile_to_ir(&source) {
        Ok(ir) => ir,
        Err(diags) => {
            for d in &diags {
                eprintln!("{}", d.render(&file_name, &source));
            }
            return Err(format!("編譯失敗：共 {} 個錯誤", diags.len()));
        }
    };

    if opts.emit == Emit::Ir {
        match &opts.output {
            Some(p) => std::fs::write(p, ir.to_string())
                .map_err(|e| format!("無法寫入 `{}`：{e}", p.display()))?,
            None => print!("{ir}"),
        }
        return Ok(());
    }

    let object = codegen::compile_object(&ir, opts.target)?;

    if opts.emit == Emit::Obj {
        let out = opts
            .output
            .unwrap_or_else(|| default_output(&opts.input, opts.target.obj_suffix()));
        return std::fs::write(&out, object)
            .map_err(|e| format!("無法寫入 `{}`：{e}", out.display()));
    }

    let exe = opts
        .output
        .unwrap_or_else(|| default_output(&opts.input, opts.target.exe_suffix()));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let obj_path = std::env::temp_dir().join(format!(
        "runxc-{}-{stamp}{}",
        std::process::id(),
        opts.target.obj_suffix()
    ));
    std::fs::write(&obj_path, object).map_err(|e| format!("無法寫入暫存目的檔：{e}"))?;
    let result = linker::link(&obj_path, &exe, opts.target, opts.linker.as_deref());
    let _ = std::fs::remove_file(&obj_path);
    result
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("runxc: 錯誤：{e}");
            return ExitCode::from(2);
        }
    };
    match run(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("runxc: 錯誤：{e}");
            ExitCode::FAILURE
        }
    }
}
