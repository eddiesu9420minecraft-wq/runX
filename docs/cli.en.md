# runxc command line reference

runxc is the ahead-of-time native compiler for runX. This page matches `runxc --help` (v0.1.0-alpha). 繁體中文：[cli.md](cli.md).

## Commands

| Command | Meaning |
| --- | --- |
| `runxc <file.rux> [options]` | Compile a single file; it **never runs** the program |
| `runxc new <name>` | Create a new project folder (`main.rux` + `runx.toml`) |
| `runxc init` | Create a project in the current folder; never overwrites `main.rux` or `runx.toml` |
| `runxc build [--no-run]` | Build from `runx.toml`. When `build.auto_run = true`, it runs the program after a successful build |
| `runxc run` | Build and run (regardless of `auto_run`); exits with the program's exit code |
| `runxc clean` | Delete only build artifacts that have a matching runxc SHA-256 record |
| `runxc check [file.rux] [--message-format json]` | Report errors without generating code |
| `runxc fmt [FILE.rux…] [--check] [--stdin]` | Format source files (whitespace and indentation only; default: the whole project) (development) |
| `runxc test [FILTER] [--profile debug\|release]` | Build and run `tests/**/*.rux`; expected output in `.out`, expected exit code in `.code` (development) |
| `runxc doctor` | Check the linker, debugger and project (development) |
| `runxc lsp [--stdio]` | Language server for editors, see `docs/editor-integration.md` (development) |
| `runxc dap` | Debug adapter for editors, see `docs/debugging.md` (development) |

## Options

| Option | Meaning |
| --- | --- |
| `-o, --output <path>` | Output path (single-file mode; default: next to the input) |
| `--target <target>` | Compilation target (default: host; overrides `build.target` in project mode) |
| `--emit exe\|obj\|ir` | Output kind: executable (default), object file, runX IR (single-file mode) |
| `--linker <program>` | Linker to use (`link.exe`, `lld-link`, `ld.lld`, `rust-lld`, `cc`, …) |
| `-O <0\|1\|2>` | Optimization: Cranelift `none` / `speed` / `speed_and_size` (single-file default: 1) |
| `--no-run` | `build`: compile only, even if `auto_run = true` |
| `--profile debug\|release`, `--release` | `build` / `run` / `test`: debug = opt-level 0 + PDB / DWARF in `build/debug/`; release = the `runx.toml` settings (default) (development) |
| `-g` | Single file: generate debug information (development) |
| `--message-format json` | `check` / `build` / `test` / `fmt` / `doctor`: JSON on stdout (development) |
| `--verbose` | Show every compilation stage |
| `--quiet` | Hide compiler logs (errors and program output are kept) |
| `--debug` | Show detailed debug information |
| `--no-color` | Disable ANSI colors (`NO_COLOR` is honored too) |
| `-h, --help` / `-V, --version` | Help / version |

## Targets

`x86_64-windows`, `aarch64-windows`, `x86_64-linux`, `aarch64-linux`, `x86_64-macos`, `aarch64-macos`

| Target | Linker required |
| --- | --- |
| Windows | MSVC `link.exe` (Visual Studio Build Tools, "Desktop development with C++", plus the Windows SDK), or `--linker lld-link` |
| Linux | `ld.lld`, or the `rust-lld` that ships with the Rust toolchain (found automatically) |
| macOS | `cc` on macOS (needs the macOS SDK) |

Without a linker you can still produce an object file with `--emit obj`.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success (or the program that was run returned 0) |
| Program's code | With `runxc run`, or `auto_run` |
| `1` | Compile, link or configuration error |
| `2` | Command-line error |

An old executable is **never** run after a failed build, and executables for another platform are never run on the host.

## Environment variables

| Variable | Meaning |
| --- | --- |
| `NO_COLOR` | Non-empty and not `0`: disable colors |
| `FORCE_COLOR` | `1`: force colors (for example in CI) |
| `TERM=dumb` | Disable colors |

## Examples

```powershell
runxc main.rux -o main.exe
runxc new HelloWorld
runxc build --no-run
runxc main.rux --target aarch64-linux --emit obj -o main.o
runxc check main.rux --message-format json
```

## Log format

Compiler logs go to **stderr** as `[ HH:MM:SS ] LEVEL message`; the program's own output goes to stdout without timestamps. See "Compiler output and logging" in the README.
