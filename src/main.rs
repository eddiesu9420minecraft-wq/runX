//! runxc: the runX compiler command-line tool.
//!
//! All compiler output (logs and diagnostics) goes to stderr through [`runx::log`];
//! stdout is reserved for program output, `--emit ir` and `check --message-format json`.

mod cli_tools;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use runx::codegen::{self, OptLevel};
use runx::log::{self, Verbosity};
use runx::project::{self, MANIFEST, Project};
use runx::target::{ALL_TARGETS, Target};
use runx::{
    Diagnostic, VERSION, artifact, build, debug, error, exit, info, link, linker, ok, run, vlog,
    warn,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Emit {
    Exe,
    Obj,
    Ir,
}

/// Why a command failed.
pub(crate) enum Failure {
    /// Print this message as an ERROR log line.
    Msg(String),
    /// Already reported (e.g. compiler diagnostics + summary).
    Reported,
}

impl From<String> for Failure {
    fn from(s: String) -> Self {
        Failure::Msg(s)
    }
}

impl From<&str> for Failure {
    fn from(s: &str) -> Self {
        Failure::Msg(s.to_string())
    }
}

/// Success carries the exit code runxc should return.
pub(crate) type CmdResult = Result<i32, Failure>;

fn help() -> String {
    format!(
        "runxc {VERSION} - the runX ahead-of-time native compiler

USAGE:
    runxc <FILE.rux> [OPTIONS]        Compile a single file (never runs it)
    runxc new <NAME>                  Create a new project (main.rux + runx.toml)
    runxc init                        Create a project in the current directory
                                      (existing files are never overwritten)
    runxc build [--no-run] [OPTIONS]  Build the project in runx.toml; runs it if auto_run = true
    runxc run [OPTIONS]               Build and run the project (regardless of auto_run)
    runxc clean                       Remove build artifacts created by runxc
    runxc check [FILE.rux] [--message-format json]
                                      Report errors without generating code
    runxc fmt [FILE.rux...] [--check] [--stdin]
                                      Format source files (default: the whole project)
    runxc test [FILTER] [--profile debug|release] [--message-format json]
                                      Build and run tests/*.rux (expected output in .out / .code)
    runxc doctor [--message-format json]
                                      Check the linker, debugger and project on this machine
    runxc lsp [--stdio]               Language Server Protocol server (for editors)
    runxc dap                         Debug Adapter Protocol server (for editors)

OPTIONS:
    -o, --output <PATH>     Output path (single-file mode; default: next to the input)
        --target <TARGET>   Compilation target (default: host; overrides build.target)
        --emit <KIND>       exe (default), obj (object file) or ir (runX IR) (single-file mode)
        --linker <PROGRAM>  Linker to use (link.exe, lld-link, ld.lld, rust-lld, cc, ...)
    -O <LEVEL>              Optimization level 0, 1 or 2 (Cranelift none / speed / speed_and_size)
        --no-run            build: compile only, even if auto_run = true
        --profile <NAME>    build / run / test: debug (opt 0 + PDB/DWARF, build/debug/) or release
        --release           Same as --profile release (the default for build and run)
    -g                      Single file: generate debug information (PDB / DWARF)
        --message-format json
                            check / build / test / fmt / doctor: machine-readable output on stdout

LOGGING:
        --verbose           Show every compilation stage
        --quiet             Hide compiler logs (errors and program output are kept)
        --debug             Show detailed compiler debug information
        --no-color          Disable ANSI colors (also honors NO_COLOR)

    -h, --help              Print help
    -V, --version           Print version

TARGETS:
    {}

EXAMPLES:
    runxc main.rux -o main.exe
    runxc new HelloWorld
    runxc build --no-run
    runxc main.rux --target aarch64-linux --emit obj -o main.o
",
        ALL_TARGETS.join("\n    ")
    )
}

/// Parsed command-line options.
#[derive(Default)]
pub(crate) struct Opts {
    positional: Vec<String>,
    output: Option<PathBuf>,
    target: Option<Target>,
    emit: Option<Emit>,
    linker: Option<String>,
    opt: Option<u8>,
    no_run: bool,
    json: bool,
    /// `-g`: generate debug information (single-file mode).
    debug_info: bool,
    /// `--profile debug|release` / `--release`.
    profile: Option<Profile>,
    /// `fmt --check`
    check: bool,
    /// `fmt --stdin`
    stdin: bool,
    /// `lsp` / `dap`: `--stdio` (the only transport; accepted for editor compatibility).
    stdio: bool,
}

/// Build profile of project mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Profile {
    /// Opt-level 0, every local in a stack slot, PDB / DWARF; output in `build/debug/`.
    Debug,
    /// The `runx.toml` settings (the default).
    Release,
}

fn parse_level(s: &str) -> Result<u8, String> {
    s.parse::<u8>()
        .ok()
        .filter(|n| *n <= 2)
        .ok_or_else(|| format!("invalid optimization level `{s}` (expected 0, 1 or 2)"))
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("option `{name}` requires a value"))
        };
        match arg.as_str() {
            "-o" | "--output" => o.output = Some(PathBuf::from(value(arg)?)),
            "--target" => o.target = Some(value(arg)?.parse::<Target>()?),
            "--emit" => {
                o.emit = Some(match value(arg)?.as_str() {
                    "exe" => Emit::Exe,
                    "obj" => Emit::Obj,
                    "ir" => Emit::Ir,
                    other => {
                        return Err(format!(
                            "unknown output kind `{other}` (expected exe, obj or ir)"
                        ));
                    }
                })
            }
            "--linker" => o.linker = Some(value(arg)?),
            "-O" | "--opt-level" => o.opt = Some(parse_level(&value(arg)?)?),
            s if s.starts_with("-O") && s.len() == 3 => o.opt = Some(parse_level(&s[2..])?),
            "--no-run" => o.no_run = true,
            "-g" => o.debug_info = true,
            "--release" => o.profile = Some(Profile::Release),
            "--profile" => {
                o.profile = Some(match value(arg)?.as_str() {
                    "debug" | "dev" => Profile::Debug,
                    "release" => Profile::Release,
                    other => {
                        return Err(format!(
                            "unknown profile `{other}` (expected debug or release)"
                        ));
                    }
                })
            }
            "--check" => o.check = true,
            "--stdin" => o.stdin = true,
            "--stdio" => o.stdio = true,
            "--message-format" => match value(arg)?.as_str() {
                "json" => o.json = true,
                "human" => o.json = false,
                other => {
                    return Err(format!(
                        "unknown message format `{other}` (expected human or json)"
                    ));
                }
            },
            // Logging flags are handled before parsing.
            "--verbose" | "--quiet" | "--debug" | "--no-color" => {}
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("unknown option `{s}` (see `runxc --help`)"));
            }
            s => o.positional.push(s.to_string()),
        }
    }
    Ok(o)
}

/// Read the logging flags before anything else is printed.
fn init_logging(args: &[String]) -> Result<(), String> {
    let has = |f: &str| args.iter().any(|a| a == f);
    let (quiet, verbose, dbg) = (has("--quiet"), has("--verbose"), has("--debug"));
    log::init(
        if dbg {
            Verbosity::Debug
        } else if verbose {
            Verbosity::Verbose
        } else if quiet {
            Verbosity::Quiet
        } else {
            Verbosity::Normal
        },
        has("--no-color"),
    );
    if quiet && (verbose || dbg) {
        return Err("`--quiet` cannot be combined with `--verbose` or `--debug`".into());
    }
    Ok(())
}

fn print_diagnostics(diags: &[Diagnostic], file: &str, sources: &runx::modules::Sources) {
    for d in diags {
        log::raw(&format!(
            "{}\n",
            sources.render(d, file, log::color_enabled())
        ));
    }
}

/// Compile `src` (with text `source`) and the modules it imports.
fn compile_at(
    src: &Path,
    source: &str,
    debug: bool,
) -> (
    Result<runx::Compiled, Vec<Diagnostic>>,
    runx::PhaseTimes,
    runx::modules::Sources,
) {
    runx::compile_source_timed(
        src,
        source,
        runx::CompileOptions { debug },
        &runx::modules::read_disk,
    )
}

pub(crate) fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn target_label(t: Target) -> String {
    format!("{t} ({}, {})", t.arch_name(), t.os_name())
}

fn opt_label(opt: OptLevel, level: u8) -> String {
    format!("opt-level {level} ({})", opt.cranelift_name())
}

/// Front end + code generation, with per-stage logs. Returns the object file bytes.
fn compile_file(
    src: &Path,
    target: Target,
    level: u8,
    debug_info: bool,
) -> Result<(Vec<u8>, Vec<String>, Duration), Failure> {
    let opt = OptLevel::from_level(level).expect("validated optimization level");
    let source = std::fs::read_to_string(src)
        .map_err(|e| format!("cannot read `{}`: {e}", src.display()))?;
    let file = src.display().to_string();
    let started = Instant::now();
    let (result, times, sources) = compile_at(src, &source, debug_info);
    let ms = |d: Option<Duration>| d.map(log::duration).unwrap_or_else(|| "-".into());
    vlog!(
        Build,
        "Lexed {} in {}",
        plural(times.tokens, "token"),
        ms(times.lex)
    );
    if times.parse.is_some() {
        vlog!(Build, "Parsed in {}", ms(times.parse));
    }
    if times.check.is_some() {
        vlog!(Build, "Type-checked in {}", ms(times.check));
    }
    let compiled = match result {
        Ok(c) => c,
        Err(diags) => {
            print_diagnostics(&diags, &file, &sources);
            let errors = diags.iter().filter(|d| d.is_error()).count();
            error!(
                "Could not compile `{file}` due to {}",
                plural(errors, "previous error")
            );
            return Err(Failure::Reported);
        }
    };
    let ir = compiled.ir;
    let insts = ir.all_insts().count();
    vlog!(
        Build,
        "Lowered to runX IR in {}: {}, {}, {}",
        ms(times.lower),
        plural(ir.functions.len(), "function"),
        plural(insts, "instruction"),
        plural(ir.strings.len(), "string constant")
    );
    debug!("Runtime pieces: {}", codegen::describe_runtime(&ir));
    if log::verbosity() >= Verbosity::Debug {
        for line in ir.to_string().lines() {
            debug!("ir | {line}");
        }
    }
    if !compiled.warnings.is_empty() {
        print_diagnostics(&compiled.warnings, &file, &sources);
        warn!(
            "`{file}` generated {}",
            plural(compiled.warnings.len(), "warning")
        );
    }
    let cg_start = Instant::now();
    let debug_src = if debug_info {
        Some(codegen::debuginfo::DebugSource {
            files: sources
                .files
                .iter()
                .map(|(p, t)| (p.clone(), t.as_bytes().to_vec()))
                .collect(),
            comp_dir: current_dir()?,
        })
    } else {
        None
    };
    let object = codegen::compile_object_with(&ir, target, opt, debug_src.as_ref())?;
    if debug_info {
        vlog!(
            Build,
            "Debug information: {}",
            if target.os == runx::target::Os::Windows {
                "CodeView (PDB)"
            } else {
                "DWARF 4"
            }
        );
    }
    vlog!(
        Build,
        "Generated {} object code for {} in {}",
        log::size(object.len() as u64),
        target.arch_name(),
        log::duration(cg_start.elapsed())
    );
    // `extern` libraries and object files for the linker.
    let mut link_inputs: Vec<String> = Vec::new();
    for f in &ir.functions {
        let Some(x) = &f.external else { continue };
        let lib = x.library.trim();
        let is_file = [".o", ".obj", ".a", ".lib"]
            .iter()
            .any(|e| lib.ends_with(e));
        let input = if is_file {
            let base = sources
                .path(x.file)
                .and_then(|p| p.parent())
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let p = base.join(lib);
            if !p.is_file() {
                return Err(format!(
                    "`extern \"{lib}\"` (for `{}`): object file {} not found",
                    x.symbol,
                    p.display()
                )
                .into());
            }
            p.display().to_string()
        } else {
            match target.os {
                runx::target::Os::Windows if lib.eq_ignore_ascii_case("kernel32") => continue,
                runx::target::Os::Windows => format!("{lib}.lib"),
                runx::target::Os::MacOs if lib == "c" || lib == "System" => continue,
                _ => format!("-l{lib}"),
            }
        };
        if !link_inputs.contains(&input) {
            link_inputs.push(input);
        }
    }
    Ok((object, link_inputs, started.elapsed()))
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

/// Link and verify an executable; returns its SHA-256 and the link time.
fn link_and_verify(
    object: Vec<u8>,
    exe: &Path,
    target: Target,
    linker: Option<&str>,
    debug_info: bool,
    extra: &[String],
) -> Result<(String, Duration), Failure> {
    let obj_path = temp_object(target);
    std::fs::write(&obj_path, object)
        .map_err(|e| format!("cannot write temporary object file: {e}"))?;
    debug!("Temporary object file: {}", obj_path.display());
    let start = Instant::now();
    let result = linker::link_with(&obj_path, exe, target, linker, debug_info, extra);
    let link_time = start.elapsed();
    let _ = std::fs::remove_file(&obj_path);
    let info = result?;
    debug!("Linker command: {}", info.command);
    link!(
        "Linked with {} in {}",
        info.linker,
        log::duration(link_time)
    );
    artifact::check_integrity(exe, target, None)?;
    vlog!(
        Info,
        "Verified {} executable structure for {}",
        match target.os {
            runx::target::Os::Windows => "PE",
            runx::target::Os::Linux => "ELF",
            runx::target::Os::MacOs => "Mach-O",
        },
        target.arch_name()
    );
    let bytes = std::fs::read(exe).map_err(|e| format!("cannot read `{}`: {e}", exe.display()))?;
    Ok((artifact::sha256_hex(&bytes), link_time))
}

/// Display a path relative to the current directory when it is inside it.
pub(crate) fn shown(p: &Path) -> String {
    std::env::current_dir()
        .ok()
        .and_then(|cwd| p.strip_prefix(&cwd).ok().map(|r| r.display().to_string()))
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| p.display().to_string())
}

fn file_size(p: &Path) -> String {
    log::size(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
}

// ───────────── single-file mode (v0.0.1 compatible) ─────────────

fn cmd_single(o: Opts) -> CmdResult {
    if o.no_run {
        return Err("`--no-run` can only be used with `runxc build`".into());
    }
    let [input] = o.positional.as_slice() else {
        return Err(if o.positional.is_empty() {
            "no input file (see `runxc --help`)".into()
        } else {
            "only one input file can be given".into()
        });
    };
    let input = PathBuf::from(input);
    if input.extension().and_then(|e| e.to_str()) != Some("rux") {
        return Err(format!(
            "input file `{}` must have the `.rux` extension",
            input.display()
        )
        .into());
    }
    let target = match o.target {
        Some(t) => t,
        None => Target::host().ok_or("cannot detect the host platform; pass `--target`")?,
    };
    if o.profile.is_some() {
        return Err(
            "`--profile` / `--release` are for project mode; use `-g` and `-O` for a single file"
                .into(),
        );
    }
    let level = o.opt.unwrap_or(if o.debug_info { 0 } else { 1 });
    let opt = OptLevel::from_level(level).unwrap();
    let emit = o.emit.unwrap_or(Emit::Exe);

    if emit == Emit::Ir {
        let source = std::fs::read_to_string(&input)
            .map_err(|e| format!("cannot read `{}`: {e}", input.display()))?;
        let file = input.display().to_string();
        let (c, _, sources) = compile_at(&input, &source, false);
        let c = match c {
            Ok(c) => c,
            Err(d) => {
                print_diagnostics(&d, &file, &sources);
                let n = d.iter().filter(|d| d.is_error()).count();
                error!(
                    "Could not compile `{file}` due to {}",
                    plural(n, "previous error")
                );
                return Err(Failure::Reported);
            }
        };
        print_diagnostics(&c.warnings, &file, &sources);
        match &o.output {
            Some(p) => {
                std::fs::write(p, c.ir.to_string())
                    .map_err(|e| format!("cannot write `{}`: {e}", p.display()))?;
                ok!("Wrote runX IR to {}", p.display());
            }
            None => print!("{}", c.ir),
        }
        return Ok(0);
    }

    let started = Instant::now();
    build!(
        "Compiling {} for {}, {}",
        shown(&input),
        target_label(target),
        opt_label(opt, level)
    );
    let (object, extra, compile_time) = compile_file(&input, target, level, o.debug_info)?;
    let stem = input
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    if emit == Emit::Obj {
        let out = o
            .output
            .unwrap_or_else(|| input.with_file_name(format!("{stem}{}", target.obj_suffix())));
        let size = object.len() as u64;
        std::fs::write(&out, object)
            .map_err(|e| format!("cannot write `{}`: {e}", out.display()))?;
        ok!(
            "Wrote object file {} ({}) in {}",
            shown(&out),
            log::size(size),
            log::duration(started.elapsed())
        );
        return Ok(0);
    }
    let exe = o
        .output
        .unwrap_or_else(|| input.with_file_name(format!("{stem}{}", target.exe_suffix())));
    let (hash, link_time) = link_and_verify(
        object,
        &exe,
        target,
        o.linker.as_deref(),
        o.debug_info,
        &extra,
    )?;
    ok!(
        "Built {}: {}, {} total (compile {}, link {})",
        shown(&exe),
        file_size(&exe),
        log::duration(started.elapsed()),
        log::duration(compile_time),
        log::duration(link_time)
    );
    vlog!(Info, "SHA-256 {hash}");
    Ok(0)
}

// ───────────── project mode ─────────────

pub(crate) fn current_dir() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|e| format!("cannot determine the current directory: {e}"))
}

fn load_project() -> Result<Project, String> {
    let cwd = current_dir()?;
    let manifest = project::find_manifest(&cwd).ok_or_else(|| {
        format!(
            "could not find `{MANIFEST}` in `{}` or any parent directory\n  = help: run `runxc init` to create one",
            cwd.display()
        )
    })?;
    debug!("Using manifest {}", manifest.display());
    project::load(&manifest)
}

fn cmd_new(o: Opts) -> CmdResult {
    let [name] = o.positional.as_slice() else {
        return Err("usage: runxc new <NAME>".into());
    };
    project::validate_new_name(name)?;
    let dir = current_dir()?.join(name);
    if dir.exists() {
        return Err(format!("`{}` already exists; nothing was changed", dir.display()).into());
    }
    std::fs::create_dir(&dir).map_err(|e| format!("cannot create `{}`: {e}", dir.display()))?;
    std::fs::write(dir.join("main.rux"), project::template_source(name))
        .and_then(|_| std::fs::write(dir.join(MANIFEST), project::template_manifest(name)))
        .map_err(|e| format!("cannot write project files: {e}"))?;
    ok!("Created project `{name}` in {}", dir.display());
    info!("  {name}/main.rux");
    info!("  {name}/{MANIFEST}");
    info!("Next: cd {name} && runxc run");
    Ok(0)
}

fn cmd_init(o: Opts) -> CmdResult {
    if !o.positional.is_empty() {
        return Err("usage: runxc init (creates a project in the current directory)".into());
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
        info!("Kept existing {MANIFEST}");
    } else {
        std::fs::write(&manifest, project::template_manifest(&name))
            .map_err(|e| format!("cannot write {MANIFEST}: {e}"))?;
        created.push(MANIFEST);
    }
    if src.exists() {
        info!("Kept existing main.rux");
    } else if !manifest_entry_exists(&manifest) {
        std::fs::write(&src, project::template_source(&name))
            .map_err(|e| format!("cannot write main.rux: {e}"))?;
        created.push("main.rux");
    }
    if created.is_empty() {
        info!("Nothing to do: the project files already exist");
    } else {
        ok!(
            "Initialized project in {}: {}",
            dir.display(),
            created.join(", ")
        );
    }
    Ok(0)
}

/// Do not create main.rux when an existing runx.toml points at another existing entry file.
fn manifest_entry_exists(manifest: &Path) -> bool {
    project::load(manifest).is_ok_and(|p| p.entry.exists())
}

fn cmd_build(o: Opts, force_run: bool) -> CmdResult {
    if o.emit.is_some() || o.output.is_some() || !o.positional.is_empty() {
        return Err(
            "project mode does not accept an input file, `-o` or `--emit`; configure them in runx.toml"
                .into(),
        );
    }
    if force_run && o.no_run {
        return Err("`runxc run` cannot be combined with `--no-run`".into());
    }
    if force_run && o.json {
        return Err(
            "`--message-format json` is for `runxc build` (which then never runs the program)"
                .into(),
        );
    }
    if o.debug_info {
        return Err("use `--profile debug` in project mode (`-g` is for a single file)".into());
    }
    let mut p = load_project()?;
    if let Some(t) = o.target {
        p.target = t;
    }
    let profile = o.profile.unwrap_or(Profile::Release);
    let debug_info = profile == Profile::Debug;
    if debug_info {
        p.opt_level = 0;
        p.output = p.debug_output();
    }
    if let Some(level) = o.opt {
        p.opt_level = level;
    }

    let started = Instant::now();
    build!(
        "Compiling {} v{} ({}) for {}, {}{}",
        p.name,
        p.version,
        shown(&p.entry),
        target_label(p.target),
        opt_label(p.opt(), p.opt_level),
        if debug_info { ", debug profile" } else { "" }
    );
    let profile_name = if debug_info { "debug" } else { "release" };
    // `--message-format json`: one JSON object on stdout; the program is not run.
    let json_fail = |f: Failure| -> Failure {
        if o.json {
            let error = match &f {
                Failure::Msg(m) => json_escape(m),
                Failure::Reported => "null".into(),
            };
            println!(
                "{{\"success\":false,\"profile\":\"{profile_name}\",\"error\":{error},\"diagnostics\":[{}]}}",
                diagnostics_json(&p.entry).join(",")
            );
        }
        f
    };
    // On a compile error we stop here: an old executable is never run.
    let (object, extra, compile_time) =
        compile_file(&p.entry, p.target, p.opt_level, debug_info).map_err(json_fail)?;
    if let Some(dir) = p.output.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| json_fail(format!("cannot create `{}`: {e}", dir.display()).into()))?;
    }
    let (hash, link_time) = link_and_verify(
        object,
        &p.output,
        p.target,
        o.linker.as_deref(),
        debug_info,
        &extra,
    )
    .map_err(json_fail)?;
    artifact::write_record(&p.output, &hash)
        .map_err(|e| format!("cannot write the SHA-256 record: {e}"))?;
    let pdb = linker::pdb_path(&p.output);
    if debug_info && p.target.os == runx::target::Os::Windows && pdb.is_file() {
        let bytes =
            std::fs::read(&pdb).map_err(|e| format!("cannot read `{}`: {e}", pdb.display()))?;
        artifact::write_record(&pdb, &artifact::sha256_hex(&bytes))
            .map_err(|e| format!("cannot write the SHA-256 record: {e}"))?;
        vlog!(Info, "Debug symbols: {} ({})", shown(&pdb), file_size(&pdb));
    }
    ok!(
        "Built {}: {}, {} total (compile {}, link {})",
        shown(&p.output),
        file_size(&p.output),
        log::duration(started.elapsed()),
        log::duration(compile_time),
        log::duration(link_time)
    );
    vlog!(
        Info,
        "SHA-256 {hash} (recorded in {})",
        artifact::record_path(&p.output).display()
    );
    if o.json {
        let size = std::fs::metadata(&p.output).map(|m| m.len()).unwrap_or(0);
        let symbols = if !debug_info {
            "null".to_string()
        } else if p.target.os == runx::target::Os::Windows {
            json_escape(&pdb.display().to_string())
        } else if p.target.os == runx::target::Os::MacOs {
            json_escape(&linker::dsym_path(&p.output).display().to_string())
        } else {
            json_escape(&p.output.display().to_string())
        };
        println!(
            "{{\"success\":true,\"profile\":\"{profile_name}\",\"target\":\"{}\",\"artifact\":{},\"debugSymbols\":{symbols},\"size\":{size},\"sha256\":\"{hash}\",\"compileMs\":{:.3},\"linkMs\":{:.3},\"totalMs\":{:.3},\"diagnostics\":[{}]}}",
            p.target,
            json_escape(&p.output.display().to_string()),
            compile_time.as_secs_f64() * 1000.0,
            link_time.as_secs_f64() * 1000.0,
            started.elapsed().as_secs_f64() * 1000.0,
            diagnostics_json(&p.entry).join(",")
        );
        return Ok(0);
    }

    let run_it = if force_run {
        true
    } else {
        p.auto_run && !o.no_run
    };
    if !run_it {
        if p.auto_run && o.no_run {
            vlog!(Info, "Not running: `--no-run` overrides auto_run = true");
        }
        return Ok(0);
    }
    if Target::host() != Some(p.target) {
        let msg = format!(
            "not running {}: it was built for {}, but this machine is {}",
            shown(&p.output),
            target_label(p.target),
            Target::host()
                .map(target_label)
                .unwrap_or_else(|| "unknown".into())
        );
        if force_run {
            return Err(msg.into());
        }
        warn!("{}", capitalize(&msg));
        return Ok(0);
    }
    run!("Running {}", shown(&p.output));
    let (code, elapsed) = artifact::run(&p.output, p.target, Some(&hash))?;
    exit!(
        code,
        "Process exited with code {code} in {}",
        log::duration(elapsed)
    );
    Ok(code)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn cmd_clean(o: Opts) -> CmdResult {
    if !o.positional.is_empty() {
        return Err("usage: runxc clean".into());
    }
    let p = load_project()?;
    let root = std::fs::canonicalize(&p.root)
        .map_err(|e| format!("cannot resolve the project directory: {e}"))?;
    let debug_exe = p.debug_output();
    // Release output, debug output and its PDB: each is deleted only when it has a
    // runxc SHA-256 record and still matches it.
    let candidates = [
        p.output.clone(),
        debug_exe.clone(),
        linker::pdb_path(&debug_exe),
    ];
    let mut removed = Vec::new();
    let mut any = false;
    for exe in &candidates {
        if artifact::read_record(exe).is_some() {
            any = true;
            removed.extend(clean_one(&root, exe)?);
        }
    }
    // dsymutil's bundle: only when it holds DWARF for the executable just removed.
    let dsym = linker::dsym_path(&debug_exe);
    let dsym_dwarf = dsym
        .join("Contents")
        .join("Resources")
        .join("DWARF")
        .join(debug_exe.file_name().unwrap_or_default());
    if !debug_exe.exists() && dsym_dwarf.is_file() && std::fs::remove_dir_all(&dsym).is_ok() {
        removed.push(dsym.display().to_string());
        // build/debug can be empty only now.
        if let Some(dir) = debug_exe.parent()
            && dir.starts_with(&p.root)
            && std::fs::remove_dir(dir).is_ok()
        {
            removed.push(dir.display().to_string());
        }
    }
    if !any {
        info!(
            "Nothing to clean (no runxc build record at {})",
            artifact::record_path(&p.output).display()
        );
        return Ok(0);
    }
    for r in &removed {
        ok!("Removed {r}");
    }
    Ok(0)
}

/// Delete one recorded build artifact (and its record); returns what was removed.
fn clean_one(root: &Path, exe: &Path) -> Result<Vec<String>, Failure> {
    let record = artifact::record_path(exe);
    let inside = |path: &Path| {
        path.parent()
            .and_then(|d| std::fs::canonicalize(d).ok())
            .is_some_and(|d| d.starts_with(root))
    };
    let Some((hash, name)) = artifact::read_record(exe) else {
        return Ok(Vec::new());
    };
    if !inside(exe) {
        return Err(format!(
            "refusing to delete `{}`: it is outside the project directory",
            exe.display()
        )
        .into());
    }
    if exe
        .file_name()
        .map(|n| n.to_string_lossy() != name)
        .unwrap_or(true)
    {
        return Err(format!(
            "the build record does not match build.output (record: {name}); nothing was deleted"
        )
        .into());
    }
    let mut removed = Vec::new();
    if exe.exists() {
        let bytes =
            std::fs::read(exe).map_err(|e| format!("cannot read `{}`: {e}", exe.display()))?;
        if artifact::sha256_hex(&bytes) != hash {
            return Err(format!(
                "refusing to delete `{}`: its SHA-256 does not match the build record (it may have been modified or replaced)",
                exe.display()
            )
            .into());
        }
        std::fs::remove_file(exe).map_err(|e| format!("cannot delete `{}`: {e}", exe.display()))?;
        removed.push(exe.display().to_string());
    }
    std::fs::remove_file(&record)
        .map_err(|e| format!("cannot delete `{}`: {e}", record.display()))?;
    removed.push(record.display().to_string());
    // Remove the output directory too if it is now empty, inside the project and not the root.
    if let Some(dir) = exe.parent() {
        let is_root = std::fs::canonicalize(dir).is_ok_and(|d| d == root);
        if !is_root && inside(dir) && std::fs::remove_dir(dir).is_ok() {
            removed.push(dir.display().to_string());
        }
    }
    Ok(removed)
}

pub(crate) fn json_escape(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

/// One diagnostic in the `--message-format json` shape (shared by check / build / test).
/// `file` is the entry file; diagnostics in modules name their own file.
fn diag_json(file: &str, sources: &runx::modules::Sources, d: &Diagnostic) -> String {
    let path;
    let file = if d.span.file == 0 {
        file
    } else {
        path = sources
            .path(d.span.file)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        &path
    };
    format!(
        "{{\"file\":{},\"severity\":\"{}\",\"code\":\"{}\",\"message\":{},\"help\":{},\"line\":{},\"column\":{},\"length\":{}}}",
        json_escape(file),
        d.level(),
        d.code,
        json_escape(&d.message),
        d.help
            .as_deref()
            .map(json_escape)
            .unwrap_or_else(|| "null".into()),
        d.span.line,
        d.span.col,
        d.span.len
    )
}

/// The diagnostics of a file that failed to compile, as JSON items.
fn diagnostics_json(src: &Path) -> Vec<String> {
    let file = src.display().to_string();
    match std::fs::read_to_string(src) {
        Ok(source) => {
            let (r, _, sources) = compile_at(src, &source, false);
            match r {
                Ok(c) => c
                    .warnings
                    .iter()
                    .map(|d| diag_json(&file, &sources, d))
                    .collect(),
                Err(d) => d.iter().map(|d| diag_json(&file, &sources, d)).collect(),
            }
        }
        Err(_) => Vec::new(),
    }
}

fn cmd_check(o: Opts) -> CmdResult {
    let src = match o.positional.as_slice() {
        [f] => PathBuf::from(f),
        [] => match load_project() {
            Ok(p) => p.entry,
            Err(e) if o.json => {
                // Lets editors show runx.toml errors too.
                println!(
                    "{{\"diagnostics\":[{{\"file\":{},\"severity\":\"error\",\"code\":\"E0300\",\"message\":{},\"line\":1,\"column\":1,\"length\":1}}]}}",
                    json_escape(MANIFEST),
                    json_escape(&e)
                );
                return Ok(1);
            }
            Err(e) => return Err(e.into()),
        },
        _ => return Err("usage: runxc check [FILE.rux]".into()),
    };
    let source = std::fs::read_to_string(&src)
        .map_err(|e| format!("cannot read `{}`: {e}", src.display()))?;
    let file = src.display().to_string();
    let (r, _, sources) = compile_at(&src, &source, false);
    let (diags, ok) = match r {
        Ok(c) => (c.warnings, true),
        Err(d) => (d, false),
    };
    if o.json {
        let items: Vec<String> = diags
            .iter()
            .map(|d| diag_json(&file, &sources, d))
            .collect();
        println!("{{\"diagnostics\":[{}]}}", items.join(","));
        return Ok(if ok { 0 } else { 1 });
    }
    print_diagnostics(&diags, &file, &sources);
    if ok {
        ok!(
            "No errors in `{file}`{}",
            if diags.is_empty() {
                String::new()
            } else {
                format!(" ({})", plural(diags.len(), "warning"))
            }
        );
        Ok(0)
    } else {
        let n = diags.iter().filter(|d| d.is_error()).count();
        error!(
            "Could not compile `{file}` due to {}",
            plural(n, "previous error")
        );
        Err(Failure::Reported)
    }
}

fn main() -> ExitCode {
    // The compiler (like rustc) runs on a thread with a large stack: deeply nested
    // programs are rejected by the parser (E0112), but the checker, IR and the
    // editor servers recurse over what is accepted. Only address space is reserved.
    let worker = std::thread::Builder::new()
        .name("runxc".into())
        .stack_size(256 << 20)
        .spawn(real_main)
        .expect("cannot start the compiler thread");
    match worker.join() {
        Ok(code) => code,
        Err(_) => ExitCode::from(101),
    }
}

fn real_main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", help());
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("runxc {VERSION} (runX v{VERSION}, backend: Cranelift)");
        return ExitCode::SUCCESS;
    }
    // Protocol servers own stdin / stdout: no logging setup, no option parsing.
    match args.first().map(String::as_str) {
        Some("dap") => std::process::exit(runx::dap::run()),
        Some("lsp") => std::process::exit(runx::lsp::run()),
        _ => {}
    }
    if let Err(e) = init_logging(&args) {
        error!("{e}");
        return ExitCode::from(2);
    }
    let (cmd, rest) = match args.first().map(String::as_str) {
        Some(
            c @ ("new" | "init" | "build" | "run" | "clean" | "check" | "fmt" | "test" | "doctor"),
        ) => (c, &args[1..]),
        _ => ("", &args[..]),
    };
    let opts = match parse_opts(rest) {
        Ok(o) => o,
        Err(e) => {
            error!("{e}");
            return ExitCode::from(2);
        }
    };
    debug!(
        "runxc {VERSION} on {}",
        Target::host()
            .map(target_label)
            .unwrap_or_else(|| "an unknown host".into())
    );
    let result = match cmd {
        "new" => cmd_new(opts),
        "init" => cmd_init(opts),
        "build" => cmd_build(opts, false),
        "run" => cmd_build(opts, true),
        "clean" => cmd_clean(opts),
        "check" => cmd_check(opts),
        "fmt" => cli_tools::cmd_fmt(opts),
        "test" => cli_tools::cmd_test(opts),
        "doctor" => cli_tools::cmd_doctor(opts),
        _ if opts.positional.is_empty() => {
            error!("no input file (see `runxc --help`)");
            return ExitCode::from(2);
        }
        _ => cmd_single(opts),
    };
    match result {
        // Pass through the full exit code of a program that was run (may exceed 255 on Windows).
        Ok(code) => std::process::exit(code),
        Err(Failure::Msg(e)) => {
            error!("{e}");
            ExitCode::FAILURE
        }
        Err(Failure::Reported) => ExitCode::FAILURE,
    }
}
