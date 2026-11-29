//! `runx.toml` 專案設定。
//!
//! ```toml
//! [project]
//! name = "HelloWorld"
//! version = "0.0.1"
//! entry = "main.rux"
//!
//! [build]
//! target = "native"
//! output = "build/HelloWorld.exe"
//! optimization = 2
//! auto_run = false
//! ```
//!
//! 所有相對路徑都以 `runx.toml` 所在的目錄為基準。

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::codegen::OptLevel;
use crate::target::Target;

pub const MANIFEST: &str = "runx.toml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    project: RawProject,
    #[serde(default)]
    build: RawBuild,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProject {
    name: String,
    version: Option<String>,
    entry: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuild {
    target: Option<String>,
    output: Option<String>,
    optimization: Option<i64>,
    auto_run: Option<bool>,
}

/// 驗證後的專案設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// `runx.toml` 所在目錄
    pub root: PathBuf,
    pub name: String,
    pub version: String,
    /// 入口原始碼（絕對路徑）
    pub entry: PathBuf,
    pub target: Target,
    /// 編譯產物（絕對路徑）
    pub output: PathBuf,
    pub opt_level: u8,
    pub auto_run: bool,
}

impl Project {
    pub fn opt(&self) -> OptLevel {
        OptLevel::from_level(self.opt_level).expect("validated")
    }

    /// Output of the debug profile: `build/debug/<file name of build.output>`.
    pub fn debug_output(&self) -> PathBuf {
        let name = self
            .output
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| self.name.clone().into());
        self.root.join("build").join("debug").join(name)
    }
}

/// 把 TOML 的位元組位移轉成行列（1 起算）。
fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, col)
}

/// 從起始目錄往上尋找 `runx.toml`。
pub fn find_manifest(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|d| d.join(MANIFEST))
        .find(|p| p.is_file())
}

/// 讀取並驗證 `runx.toml`。
pub fn load(manifest: &Path) -> Result<Project, String> {
    let text = std::fs::read_to_string(manifest)
        .map_err(|e| format!("cannot read `{}`: {e}", manifest.display()))?;
    parse(&text, manifest)
}

/// 解析 `runx.toml` 的內容；`manifest` 用來決定專案根目錄與錯誤訊息中的檔名。
pub fn parse(text: &str, manifest: &Path) -> Result<Project, String> {
    let file = manifest.display();
    let raw: RawManifest = toml::from_str(text).map_err(|e| {
        let at = e
            .span()
            .map(|s| {
                let (l, c) = line_col(text, s.start);
                format!(":{l}:{c}")
            })
            .unwrap_or_default();
        format!(
            "invalid configuration in `{file}{at}`: {}\n  = help: supported keys are [project] name, version, entry and [build] target, output, optimization, auto_run",
            e.message().trim()
        )
    })?;
    let root = manifest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let root = if root.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        root
    };

    let name = raw.project.name.trim().to_string();
    if name.is_empty() {
        return Err(format!("`{file}`: `project.name` must not be empty"));
    }
    let version = raw.project.version.unwrap_or_else(|| "0.0.1".into());
    let entry = raw.project.entry.unwrap_or_else(|| "main.rux".into());
    if !entry.ends_with(".rux") {
        return Err(format!(
            "`{file}`: `project.entry` must be a `.rux` file (found `{entry}`)"
        ));
    }

    let target = match raw.build.target.as_deref() {
        None | Some("native") => Target::host().ok_or_else(|| {
            format!("`{file}`: cannot detect the host platform; set `build.target` explicitly")
        })?,
        Some(t) => t
            .parse::<Target>()
            .map_err(|e| format!("`{file}`: invalid `build.target`: {e} (or use \"native\")"))?,
    };

    let opt_level = match raw.build.optimization {
        None => 2,
        Some(n @ 0..=2) => n as u8,
        Some(n) => {
            return Err(format!(
                "`{file}`: unsupported `build.optimization` value {n}\n  = help: use 0, 1 or 2 (Cranelift opt_level `none`, `speed`, `speed_and_size`)"
            ));
        }
    };

    let output = raw
        .build
        .output
        .unwrap_or_else(|| format!("build/{name}{}", target.exe_suffix()));
    if output.trim().is_empty() {
        return Err(format!("`{file}`: `build.output` must not be empty"));
    }
    let entry_path = join_relative(&root, &entry);
    let output_path = join_relative(&root, &output);
    if output.ends_with(".rux")
        || output_path == entry_path
        || output_path.file_name().is_some_and(|n| n == MANIFEST)
    {
        return Err(format!(
            "`{file}`: `build.output` (`{output}`) must not point to a source file or to the manifest"
        ));
    }

    Ok(Project {
        root,
        name,
        version,
        entry: entry_path,
        target,
        output: output_path,
        opt_level,
        auto_run: raw.build.auto_run.unwrap_or(false),
    })
}

/// Join a manifest path (written with `/` or `\`) onto the project root using native separators.
fn join_relative(root: &Path, rel: &str) -> PathBuf {
    let p = Path::new(rel);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    rel.split(['/', '\\'])
        .filter(|c| !c.is_empty() && *c != ".")
        .fold(root.to_path_buf(), |acc, c| acc.join(c))
}

/// 新專案的 `main.rux`。
pub fn template_source(name: &str) -> String {
    let name = name.replace(['\n', '\r'], " ");
    format!(
        "// {name}: a runX project\n--init using io\n\n--main\n    io.print(\"Hello, runX!\")\n--end\n"
    )
}

/// 新專案的 `runx.toml`（預設 auto_run = false，避免意外執行程式）。
pub fn template_manifest(name: &str) -> String {
    let quoted = toml::Value::String(name.to_string()).to_string();
    let output = toml::Value::String(format!(
        "build/{}{}",
        sanitize_file_name(name),
        Target::host().map(|t| t.exe_suffix()).unwrap_or("")
    ))
    .to_string();
    format!(
        "[project]\nname = {quoted}\nversion = \"0.0.1\"\nentry = \"main.rux\"\n\n[build]\n# \"native\" or one of x86_64-windows, aarch64-windows, x86_64-linux, aarch64-linux, x86_64-macos, aarch64-macos\ntarget = \"native\"\noutput = {output}\n# 0 = none, 1 = speed, 2 = speed_and_size (Cranelift opt_level)\noptimization = 2\n# run the native executable after a successful `runxc build`\nauto_run = false\n"
    )
}

fn sanitize_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 驗證 `runxc new` 的專案名稱（只能是單一目錄名稱）。
pub fn validate_new_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return Err(format!(
            "invalid project name `{name}`: it must be a single directory name without path separators or any of : * ? \" < > |"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Result<Project, String> {
        parse(text, Path::new("/proj/runx.toml"))
    }

    #[test]
    fn full_manifest() {
        let pr = p("[project]\nname = \"HelloWorld\"\nversion = \"0.0.1\"\nentry = \"main.rux\"\n\n[build]\ntarget = \"aarch64-linux\"\noutput = \"main.exe\"\noptimization = 1\nauto_run = true\n").unwrap();
        assert_eq!(pr.name, "HelloWorld");
        assert_eq!(pr.entry, Path::new("/proj").join("main.rux"));
        assert_eq!(pr.output, Path::new("/proj").join("main.exe"));
        assert_eq!(pr.target.to_string(), "aarch64-linux");
        assert_eq!(pr.opt(), OptLevel::Speed);
        assert!(pr.auto_run);
    }

    #[test]
    fn defaults() {
        let pr = p("[project]\nname = \"app\"\n").unwrap();
        assert_eq!(pr.version, "0.0.1");
        assert_eq!(pr.entry, Path::new("/proj").join("main.rux"));
        assert_eq!(Some(pr.target), Target::host());
        assert_eq!(pr.opt_level, 2);
        assert!(!pr.auto_run, "auto_run must default to false");
        assert!(pr.output.starts_with(Path::new("/proj").join("build")));
    }

    #[test]
    fn errors_are_clear() {
        let e = p("[project]\nname = \"a\"\ncolour = 1\n").unwrap_err();
        assert!(e.contains("runx.toml:3:1") && e.contains("colour"), "{e}");
        let e = p("[project]\nname = \"a\"\n[build]\nauto_run = \"yes\"\n").unwrap_err();
        assert!(e.contains(":4:") && e.contains("bool"), "{e}");
        let e = p("[project]\nname = \"a\"\n[build]\noptimization = 3\n").unwrap_err();
        assert!(
            e.contains("optimization") && e.contains("speed_and_size"),
            "{e}"
        );
        let e = p("[project]\nname = \"a\"\n[build]\ntarget = \"riscv64-linux\"\n").unwrap_err();
        assert!(e.contains("build.target"), "{e}");
        let e = p("[build]\ntarget = \"native\"\n").unwrap_err();
        assert!(e.contains("project"), "{e}");
        let e = p("[project]\nname = \"a\"\nentry = \"main.txt\"\n").unwrap_err();
        assert!(e.contains(".rux"), "{e}");
        let e = p("[project]\nname = \"a\"\n[build]\noutput = \"main.rux\"\n").unwrap_err();
        assert!(e.contains("build.output"), "{e}");
        let e = p("[project]\nname = \"a\"\n[tool]\nx = 1\n").unwrap_err();
        assert!(e.contains("tool"), "{e}");
    }

    #[test]
    fn templates_parse_and_compile() {
        let m = template_manifest("Hello \"World\"");
        let pr = p(&m).unwrap();
        assert_eq!(pr.name, "Hello \"World\"");
        assert!(!pr.auto_run);
        let src = template_source("x");
        assert!(src.contains("--main") && !src.contains("--run\n"));
        crate::compile(&src).unwrap();
    }

    #[test]
    fn new_names() {
        assert!(validate_new_name("HelloWorld").is_ok());
        assert!(validate_new_name("我的專案").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "c:x"] {
            assert!(validate_new_name(bad).is_err(), "{bad}");
        }
    }
}
