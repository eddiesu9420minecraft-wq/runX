//! 呼叫系統連結器，把目的檔連結成原生執行檔。

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::codegen::entry_symbol;
use crate::target::{Arch, Os, Target};

/// What was used to link (for logging).
#[derive(Debug, Clone)]
pub struct LinkInfo {
    /// Linker file name, e.g. `link.exe` or `rust-lld.exe`.
    pub linker: String,
    /// Full command line.
    pub command: String,
}

/// Link `obj` into `exe`. `linker` is the program given with `--linker`, if any.
pub fn link(
    obj: &Path,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
) -> Result<LinkInfo, String> {
    link_with(obj, exe, target, linker, false, &[])
}

/// The program database `link.exe /DEBUG` writes next to a Windows executable.
pub fn pdb_path(exe: &Path) -> PathBuf {
    exe.with_extension("pdb")
}

/// The debug-symbol bundle `dsymutil` writes next to a macOS executable.
pub fn dsym_path(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_os_string();
    name.push(".dSYM");
    PathBuf::from(name)
}

/// Like [`link`]; with `debug`, keep the debug information: Windows writes a PDB
/// (`/DEBUG:FULL /PDB:<exe>.pdb`), macOS runs `dsymutil` (the DWARF stays in the
/// object file otherwise, which is deleted after linking), Linux keeps the DWARF
/// sections in the executable.
pub fn link_with(
    obj: &Path,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
    debug: bool,
    extra: &[String],
) -> Result<LinkInfo, String> {
    let mut cmd = match target.os {
        Os::Windows => windows_command(obj, exe, target, linker)?,
        Os::Linux => linux_command(obj, exe, target, linker)?,
        Os::MacOs => macos_command(obj, exe, target, linker)?,
    };
    // `extern` libraries / object files (`foo.lib`, `-lm`, `native/add.o`).
    cmd.args(extra);
    if debug && target.os == Os::Windows {
        cmd.arg("/DEBUG:FULL")
            .arg(format!("/PDB:{}", pdb_path(exe).display()))
            .arg("/INCREMENTAL:NO");
    }
    let program = cmd.get_program().to_string_lossy().to_string();
    let info = LinkInfo {
        linker: Path::new(&program)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| program.clone()),
        command: std::iter::once(program.clone())
            .chain(cmd.get_args().map(|a| a.to_string_lossy().to_string()))
            .collect::<Vec<_>>()
            .join(" "),
    };
    let output = cmd
        .output()
        .map_err(|e| format!("failed to run linker `{program}`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "linker `{}` failed ({}):\n{}{}",
            info.linker,
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    if debug && target.os == Os::MacOs {
        let out = Command::new("dsymutil")
            .arg(exe)
            .arg("-o")
            .arg(dsym_path(exe))
            .output()
            .map_err(|e| format!("failed to run `dsymutil`: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "`dsymutil` failed ({}):\n{}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    Ok(info)
}

/// The linker runxc would use for `target` (for `runxc doctor`).
pub fn find_linker(target: Target, linker: Option<&str>) -> Result<String, String> {
    let (obj, exe) = (Path::new("x.o"), Path::new("x"));
    let cmd = match target.os {
        Os::Windows => windows_command(obj, exe, target, linker)?,
        Os::Linux => linux_command(obj, exe, target, linker)?,
        Os::MacOs => macos_command(obj, exe, target, linker)?,
    };
    Ok(cmd.get_program().to_string_lossy().to_string())
}

/// Main-thread stack reserve of Windows executables, in bytes (8 MiB).
pub const WINDOWS_STACK_RESERVE: u64 = 8 * 1024 * 1024;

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
            .ok_or("no linker found for Windows targets: install Visual Studio Build Tools (\"Desktop development with C++\") or pass `--linker lld-link`")?,
    };
    cmd.arg("/NOLOGO")
        .arg("/SUBSYSTEM:CONSOLE")
        .arg(format!("/ENTRY:{}", entry_symbol(&target)))
        .arg("/NODEFAULTLIB")
        // Reserve 8 MiB of stack for the main thread (the Windows default is 1 MiB),
        // matching the usual Linux limit so deep recursion behaves the same on both.
        // Only address space is reserved; the file size does not change.
        .arg(format!("/STACK:{WINDOWS_STACK_RESERVE}"))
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
                    "no linker found for {target}: install `ld.lld`, pass `--linker <path>`, or use `--emit obj`"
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
                "no linker found for {target}: linking requires the macOS SDK; build on macOS, or use `--emit obj` to produce only an object file"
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
