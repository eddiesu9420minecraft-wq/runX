//! 呼叫系統連結器，把目的檔連結成原生執行檔。

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::codegen::entry_symbol;
use crate::target::{Arch, Os, Target};

/// 連結 `obj` 產生 `exe`。`linker` 為使用者以 `--linker` 指定的連結器。
pub fn link(obj: &Path, exe: &Path, target: Target, linker: Option<&str>) -> Result<(), String> {
    let mut cmd = match target.os {
        Os::Windows => windows_command(obj, exe, target, linker)?,
        Os::Linux => linux_command(obj, exe, target, linker)?,
        Os::MacOs => macos_command(obj, exe, target, linker)?,
    };
    let output = cmd.output().map_err(|e| {
        format!(
            "無法執行連結器 `{}`：{e}",
            cmd.get_program().to_string_lossy()
        )
    })?;
    if !output.status.success() {
        return Err(format!(
            "連結失敗（{}）：\n{}{}",
            cmd.get_program().to_string_lossy(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn is_rust_lld(program: &str) -> bool {
    Path::new(program)
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("rust-lld"))
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ""] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter()
            .map(|e| dir.join(format!("{name}{e}")))
            .find(|p| p.is_file())
    })
}

/// Rust 工具鏈內附的 `rust-lld`（可連結任何架構的 ELF / COFF）。
fn rustup_lld() -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "rust-lld.exe"
    } else {
        "rust-lld"
    };
    let in_sysroot = |sysroot: &Path| -> Option<PathBuf> {
        std::fs::read_dir(sysroot.join("lib").join("rustlib"))
            .ok()?
            .flatten()
            .map(|e| e.path().join("bin").join(exe))
            .find(|p| p.is_file())
    };
    // 1. 目前使用中的工具鏈
    if let Ok(out) = Command::new("rustc").args(["--print", "sysroot"]).output() {
        let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if let Some(p) = in_sysroot(&sysroot) {
            return Some(p);
        }
    }
    // 2. 掃描 rustup 安裝的所有工具鏈
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
            Some(PathBuf::from(home).join(".rustup"))
        })?;
    std::fs::read_dir(rustup_home.join("toolchains"))
        .ok()?
        .flatten()
        .find_map(|e| in_sysroot(&e.path()))
}

/// 最新版 Windows SDK 中指定架構的 `um` 函式庫目錄（kernel32.lib 所在處）。
fn windows_sdk_um_lib(arch: Arch) -> Option<PathBuf> {
    let dir = if arch == Arch::X86_64 { "x64" } else { "arm64" };
    let mut roots = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(pf) = std::env::var_os(var) {
            roots.push(
                PathBuf::from(pf)
                    .join("Windows Kits")
                    .join("10")
                    .join("Lib"),
            );
        }
    }
    let mut found: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| std::fs::read_dir(r).ok())
        .flatten()
        .flatten()
        .map(|e| e.path().join("um").join(dir))
        .filter(|p| p.join("kernel32.lib").is_file() || p.join("kernel32.Lib").is_file())
        .collect();
    found.sort();
    found.pop()
}

fn windows_command(
    obj: &Path,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
) -> Result<Command, String> {
    let (machine, arch_name) = match target.arch {
        Arch::X86_64 => ("X64", "x86_64"),
        Arch::Aarch64 => ("ARM64", "aarch64"),
    };
    let mut cmd = match linker {
        Some(l) => {
            let mut c = Command::new(l);
            if is_rust_lld(l) {
                c.args(["-flavor", "link"]);
            }
            c
        }
        None => find_msvc_tools::find(arch_name, "link.exe")
            // 沒有安裝 ARM64 版工具組時，x64 版 link.exe 也能透過 /MACHINE:ARM64 產生 ARM64 執行檔。
            .or_else(|| find_msvc_tools::find("x86_64", "link.exe"))
            .or_else(|| find_in_path("lld-link").map(Command::new))
            .ok_or("找不到 Windows 連結器：請安裝 Visual Studio Build Tools（C++ 工作負載），或以 --linker 指定 lld-link")?,
    };
    cmd.arg("/NOLOGO")
        .arg("/SUBSYSTEM:CONSOLE")
        .arg(format!("/ENTRY:{}", entry_symbol(&target)))
        .arg("/NODEFAULTLIB")
        .arg(format!("/MACHINE:{machine}"));
    if let Some(lib) = windows_sdk_um_lib(target.arch) {
        cmd.arg(format!("/LIBPATH:{}", lib.display()));
    }
    cmd.arg(format!("/OUT:{}", exe.display()))
        .arg(obj)
        .arg("kernel32.lib");
    Ok(cmd)
}

fn linux_command(
    obj: &Path,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
) -> Result<Command, String> {
    let host = Target::host();
    let mut cmd = match linker {
        Some(l) => {
            let mut c = Command::new(l);
            if is_rust_lld(l) {
                c.args(["-flavor", "gnu"]);
            }
            c
        }
        None => {
            if let Some(p) = find_in_path("ld.lld") {
                Command::new(p)
            } else if let Some(p) = rustup_lld() {
                let mut c = Command::new(p);
                c.args(["-flavor", "gnu"]);
                c
            } else if host == Some(target) {
                Command::new("ld")
            } else {
                return Err(format!(
                    "找不到可連結 {target} 的連結器：請安裝 ld.lld，或以 --linker 指定，或改用 --emit obj"
                ));
            }
        }
    };
    // 產生的程式不依賴 libc，因此直接靜態連結。
    let emulation = if target.arch == Arch::X86_64 {
        "elf_x86_64"
    } else {
        "aarch64linux"
    };
    cmd.args([
        "-m",
        emulation,
        "-static",
        "-nostdlib",
        "-e",
        entry_symbol(&target),
        "-o",
    ])
    .arg(exe)
    .arg(obj);
    Ok(cmd)
}

fn macos_command(
    obj: &Path,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
) -> Result<Command, String> {
    let host = Target::host();
    let program = match linker {
        Some(l) => l.to_string(),
        None if host.is_some_and(|h| h.os == Os::MacOs) => "cc".to_string(),
        None => {
            return Err(format!(
                "連結 {target} 需要 macOS 的 SDK 與連結器：請在 macOS 上編譯，或改用 --emit obj 只產生目的檔"
            ));
        }
    };
    let arch = if target.arch == Arch::X86_64 {
        "x86_64"
    } else {
        "arm64"
    };
    let mut cmd = Command::new(program);
    cmd.args(["-arch", arch, "-o"]).arg(exe).arg(obj);
    Ok(cmd)
}
