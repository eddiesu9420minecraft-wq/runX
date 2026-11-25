//! 編譯目標（CPU 架構 + 作業系統）。

use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub arch: Arch,
    pub os: Os,
}

/// 支援的目標名稱。
pub const ALL_TARGETS: &[&str] = &[
    "x86_64-windows",
    "aarch64-windows",
    "x86_64-linux",
    "aarch64-linux",
    "x86_64-macos",
    "aarch64-macos",
];

impl Target {
    /// 編譯器本身所在的平台。
    pub fn host() -> Option<Target> {
        let arch = match std::env::consts::ARCH {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Aarch64,
            _ => return None,
        };
        let os = match std::env::consts::OS {
            "windows" => Os::Windows,
            "linux" => Os::Linux,
            "macos" => Os::MacOs,
            _ => return None,
        };
        Some(Target { arch, os })
    }

    /// 傳給 Cranelift 的完整 target triple。
    pub fn triple(&self) -> &'static str {
        match (self.arch, self.os) {
            (Arch::X86_64, Os::Windows) => "x86_64-pc-windows-msvc",
            (Arch::Aarch64, Os::Windows) => "aarch64-pc-windows-msvc",
            (Arch::X86_64, Os::Linux) => "x86_64-unknown-linux-gnu",
            (Arch::Aarch64, Os::Linux) => "aarch64-unknown-linux-gnu",
            (Arch::X86_64, Os::MacOs) => "x86_64-apple-darwin",
            (Arch::Aarch64, Os::MacOs) => "aarch64-apple-darwin",
        }
    }

    pub fn exe_suffix(&self) -> &'static str {
        if self.os == Os::Windows { ".exe" } else { "" }
    }

    pub fn obj_suffix(&self) -> &'static str {
        if self.os == Os::Windows { ".obj" } else { ".o" }
    }
}

impl Target {
    /// CPU architecture name, e.g. `x86_64` or `ARM64`.
    pub fn arch_name(&self) -> &'static str {
        match self.arch {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "ARM64",
        }
    }

    /// Operating system name, e.g. `Windows`.
    pub fn os_name(&self) -> &'static str {
        match self.os {
            Os::Windows => "Windows",
            Os::Linux => "Linux",
            Os::MacOs => "macOS",
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let arch = match self.arch {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        };
        let os = match self.os {
            Os::Windows => "windows",
            Os::Linux => "linux",
            Os::MacOs => "macos",
        };
        write!(f, "{arch}-{os}")
    }
}

impl FromStr for Target {
    type Err = String;

    /// 接受 `x86_64-windows`、`arm64-linux`、`aarch64-apple-darwin` 等寫法。
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_ascii_lowercase();
        let (arch_part, rest) = lower.split_once('-').ok_or_else(|| unknown(s))?;
        let arch = match arch_part {
            "x86_64" | "x64" | "amd64" => Arch::X86_64,
            "aarch64" | "arm64" => Arch::Aarch64,
            _ => return Err(unknown(s)),
        };
        let os = if rest.contains("windows") {
            Os::Windows
        } else if rest.contains("linux") {
            Os::Linux
        } else if rest.contains("macos") || rest.contains("darwin") || rest.contains("apple") {
            Os::MacOs
        } else {
            return Err(unknown(s));
        };
        Ok(Target { arch, os })
    }
}

fn unknown(s: &str) -> String {
    format!(
        "unsupported target `{s}` (supported: {})",
        ALL_TARGETS.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_targets() {
        for name in ALL_TARGETS {
            let t: Target = name.parse().unwrap();
            assert_eq!(&t.to_string(), name);
            assert_eq!(t.triple().parse::<Target>().unwrap(), t);
        }
        assert_eq!(
            "arm64-windows".parse::<Target>().unwrap(),
            Target {
                arch: Arch::Aarch64,
                os: Os::Windows
            }
        );
        assert!("riscv64-linux".parse::<Target>().is_err());
        assert!("x86_64-freebsd".parse::<Target>().is_err());
    }
}
