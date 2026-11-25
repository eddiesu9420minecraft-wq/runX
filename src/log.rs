//! Unified compiler logger.
//!
//! Every runxc log line goes to **stderr** in the form
//!
//! ```text
//! [ HH:MM:SS ] LEVEL Message
//! ```
//!
//! using the local wall-clock time (24-hour). The program's own stdout is never
//! touched, and nothing here is linked into generated executables: user output from
//! `io.print`, `io.write` and `shell` is written directly by the native program.

use std::fmt;
use std::io::{IsTerminal, Write};
use std::sync::OnceLock;
use std::time::Duration;

/// How much runxc prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verbosity {
    /// `--quiet`: errors only (diagnostics and program output are unaffected).
    Quiet,
    /// Default: one line per major step.
    Normal,
    /// `--verbose`: every compilation stage.
    Verbose,
    /// `--debug`: internal compiler details as well.
    Debug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Build,
    Link,
    Ok,
    Warn,
    Error,
    Run,
    /// Process finished with this exit code.
    Exit(i32),
    Debug,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Build => "BUILD",
            Level::Link => "LINK",
            Level::Ok => "OK",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
            Level::Run => "RUN",
            Level::Exit(_) => "EXIT",
            Level::Debug => "DEBUG",
        }
    }

    /// ANSI SGR color for the level tag.
    fn color(self) -> &'static str {
        match self {
            Level::Info | Level::Build => "1;34", // blue
            Level::Link => "1;35",                // magenta
            Level::Ok => "1;32",                  // green
            Level::Warn => "1;33",                // yellow
            Level::Error => "1;31",               // red
            Level::Run => "1;36",                 // cyan
            Level::Exit(0) => "1;32",
            Level::Exit(_) => "1;31",
            Level::Debug => "90", // gray
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Config {
    verbosity: Verbosity,
    color: bool,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

fn config() -> Config {
    *CONFIG.get_or_init(|| Config {
        verbosity: Verbosity::Normal,
        color: detect_color(false),
    })
}

/// Configure the logger once, before the first message.
pub fn init(verbosity: Verbosity, no_color: bool) {
    let _ = CONFIG.set(Config {
        verbosity,
        color: detect_color(no_color),
    });
}

pub fn verbosity() -> Verbosity {
    config().verbosity
}

/// Whether ANSI colors are used on stderr (also used for diagnostics).
pub fn color_enabled() -> bool {
    config().color
}

/// Decide whether stderr can display ANSI colors.
///
/// Order: `--no-color` / `NO_COLOR` disable; `CLICOLOR_FORCE` / `FORCE_COLOR` force;
/// `TERM=dumb` or a non-terminal stderr (pipes, files, CI logs) disable; on Windows the
/// console must accept `ENABLE_VIRTUAL_TERMINAL_PROCESSING` (Windows Terminal, VS Code,
/// PowerShell on Windows 10+); otherwise colors are off.
fn detect_color(no_color: bool) -> bool {
    let env_set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty() && v != "0");
    if no_color || env_set("NO_COLOR") {
        return false;
    }
    if env_set("CLICOLOR_FORCE") || env_set("FORCE_COLOR") {
        enable_virtual_terminal();
        return true;
    }
    if std::env::var("TERM").is_ok_and(|t| t == "dumb") || !std::io::stderr().is_terminal() {
        return false;
    }
    enable_virtual_terminal()
}

#[cfg(windows)]
fn enable_virtual_terminal() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE,
        SetConsoleMode,
    };
    // SAFETY: plain Win32 calls on the process's own stderr handle.
    unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return false;
        }
        mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn enable_virtual_terminal() -> bool {
    true
}

fn shown(level: Level, min: Verbosity) -> bool {
    let v = config().verbosity;
    match level {
        Level::Error => true,
        Level::Debug => v >= Verbosity::Debug,
        _ => v >= min,
    }
}

fn write_line(level: Level, msg: fmt::Arguments) {
    let time = chrono::Local::now().format("%H:%M:%S");
    let tag = format!("{:<5}", level.name());
    let line = if config().color {
        format!(
            "\x1b[90m[ {time} ]\x1b[0m \x1b[{}m{tag}\x1b[0m {msg}\n",
            level.color()
        )
    } else {
        format!("[ {time} ] {tag} {msg}\n")
    };
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(line.as_bytes());
    let _ = err.flush();
}

/// Log at normal verbosity.
pub fn log(level: Level, msg: fmt::Arguments) {
    if shown(level, Verbosity::Normal) {
        write_line(level, msg);
    }
}

/// Log only with `--verbose` (or `--debug`).
pub fn verbose(level: Level, msg: fmt::Arguments) {
    if shown(level, Verbosity::Verbose) {
        write_line(level, msg);
    }
}

/// Write pre-rendered text (diagnostics) to stderr without a log prefix.
pub fn raw(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

#[macro_export]
macro_rules! info { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Info, format_args!($($t)*)) } }
#[macro_export]
macro_rules! build { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Build, format_args!($($t)*)) } }
#[macro_export]
macro_rules! link { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Link, format_args!($($t)*)) } }
#[macro_export]
macro_rules! ok { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Ok, format_args!($($t)*)) } }
#[macro_export]
macro_rules! warn { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Warn, format_args!($($t)*)) } }
#[macro_export]
macro_rules! error { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Error, format_args!($($t)*)) } }
#[macro_export]
macro_rules! run { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Run, format_args!($($t)*)) } }
#[macro_export]
macro_rules! exit { ($code:expr, $($t:tt)*) => { $crate::log::log($crate::log::Level::Exit($code), format_args!($($t)*)) } }
#[macro_export]
macro_rules! debug { ($($t:tt)*) => { $crate::log::log($crate::log::Level::Debug, format_args!($($t)*)) } }
/// `vlog!(Build, "...")`: only shown with `--verbose`.
#[macro_export]
macro_rules! vlog { ($lvl:ident, $($t:tt)*) => { $crate::log::verbose($crate::log::Level::$lvl, format_args!($($t)*)) } }

/// `12.3 ms` / `1.23 s`
pub fn duration(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1.0 {
        format!("{:.2} ms", ms)
    } else if ms < 1000.0 {
        format!("{:.1} ms", ms)
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

/// `3,072 bytes (3.00 KiB)`
pub fn size(bytes: u64) -> String {
    let digits = bytes.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let unit = if bytes < 1024 * 1024 {
        format!("{:.2} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    };
    format!("{grouped} bytes ({unit})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(size(3072), "3,072 bytes (3.00 KiB)");
        assert_eq!(size(512), "512 bytes (0.50 KiB)");
        assert_eq!(size(2_389_800), "2,389,800 bytes (2.28 MiB)");
        assert_eq!(duration(Duration::from_micros(250)), "0.25 ms");
        assert_eq!(duration(Duration::from_micros(12_345)), "12.3 ms");
        assert_eq!(duration(Duration::from_millis(2500)), "2.50 s");
    }

    #[test]
    fn level_tags_and_colors() {
        assert_eq!(format!("{:<5}", Level::Ok.name()), "OK   ");
        assert_eq!(Level::Exit(0).color(), "1;32");
        assert_eq!(Level::Exit(3).color(), "1;31");
        assert_eq!(Level::Link.color(), "1;35");
        assert_eq!(Level::Run.color(), "1;36");
        assert_eq!(Level::Debug.color(), "90");
    }
}
