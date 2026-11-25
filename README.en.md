# runX

**runX — Write simply. Run natively.**

English · [繁體中文](README.md)

runX is an original programming language built from scratch. Source files use the `.rux` extension.
The compiler, **runxc**, is written in Rust and compiles **ahead of time**: [Cranelift](https://cranelift.dev/) generates native x86_64 and ARM64 machine code, which is linked into tiny native executables with no C runtime.

> Current version: **v0.0.2** (early stage; apart from `--init` and `using`, the syntax may still change)

```rux
--init using io
--init using string
--init using shell

main {
    io.print(6)
}

add(int a, int b) -> int {
    return a + b
}

--run main
--run shell("echo 5")

--main
    int a = 100
    int b = 200

    io.print(a + b * 2)
    io.print(add(100, 200))
    io.print("Hello, runX v0.0.2!")
--end
```

```text
6
5
500
300
Hello, runX v0.0.2!
```

---

## Contents

- [Installing and building](#installing-and-building)
- [Quick start](#quick-start)
- [Language overview](#language-overview)
- [Shell and security](#shell-and-security)
- [runx.toml project file](#runxtoml-project-file)
- [CLI](#cli)
- [Compiler output and logging](#compiler-output-and-logging)
- [VS Code extension](#vs-code-extension)
- [Compiler architecture](#compiler-architecture)
- [Platform support and verification](#platform-support-and-verification)
- [Performance and binary size](#performance-and-binary-size)
- [Tests](#tests)
- [Antivirus compatibility](#antivirus-compatibility)
- [Limitations and unfinished features](#limitations-and-unfinished-features)
- [License](#license)

The language specification ([docs/language-spec.md](docs/language-spec.md)) and the compiler architecture document ([docs/architecture.md](docs/architecture.md)) are written in Traditional Chinese.

---

## Installing and building

| Tool | Purpose |
| --- | --- |
| Rust 1.85 or newer (with Cargo) | Build runxc |
| Windows: Visual Studio Build Tools ("Desktop development with C++") and the Windows SDK | Link Windows executables (`link.exe`, `kernel32.lib`) |
| Linux targets: `ld.lld`, or the `rust-lld` that ships with the Rust toolchain (found automatically) | Link ELF executables |
| macOS targets: `cc` on macOS | Link Mach-O executables |

```powershell
cd D:\runX
cargo build --release
.\target\release\runxc.exe --version
```

## Quick start

### Project mode

```powershell
runxc new HelloWorld
cd HelloWorld
runxc run
```

`runxc new` creates:

```text
HelloWorld/
├── main.rux
└── runx.toml
```

### Single-file mode (same as v0.0.1; never runs the program)

```powershell
runxc main.rux -o main.exe
.\main.exe
```

## Language overview

### Program structure

| Item | Meaning |
| --- | --- |
| `--init using <library>` | Load a library (`io`, `string`, `shell`); must come first |
| `--main` … `--end` | Main block; at most one per program; optional |
| `--run <function>` | Run a function without parameters (parentheses optional) |
| `--run <function>(<args>)` | Run a function with arguments |
| `--run shell("<command>")` | Run a shell command |
| Function declaration | `name(params) -> type { … }`; no `fn` keyword |

All `--run` directives and the `--main` block run **in source order**, from a single native entry point. Declaring a function does not run it, and a function named `main` is an ordinary function. Single-line `--run` needs no `--end`.

> The v0.0.1 multi-line `--run` … `--end` block still works but is deprecated (warning `W0001`); use `--main` … `--end`.

### Functions

```rux
--init using io

multiply(int a, int b) -> int {
    return a * b
}

calculate(int x) -> int {
    return multiply(x, 2)      // functions can call each other
}

main {                         // parentheses are optional without parameters
    io.print(calculate(100))   // calls always need parentheses
    io.print(square(12))       // forward references work
}

square(int n) -> int {
    int result = n * n         // locals live only inside this function
    return result
}

--run main
```

- Parameters and return values can be `int` or `string`; a function without a return type is `void`.
- Every function and the `--main` block has its own scope; there are no global variables.
- The compiler checks argument counts and types, return types, missing `return`, duplicate and undefined functions, and scope leaks.

### Types, variables and arithmetic

| Type | Meaning |
| --- | --- |
| `int` | 64-bit signed integer; `+ - * /`, wrapping overflow, `/` truncates toward zero, division by zero is a runtime error (exit code 1) |
| `string` | Immutable UTF-8 string (using the type requires `--init using string`) |

### Standard library

| Function | Meaning |
| --- | --- |
| `io.print(x)` | Print an `int` or `string` and a newline |
| `io.write(x)` | Print without a newline |
| `string.len(s)` | Length in UTF-8 bytes |
| `shell(cmd)` | Run a shell command and return its exit code (requires `--init using shell`) |

## Shell and security

`shell("…")` runs only **when the compiled program runs**. runxc never executes shell commands or any user code while compiling.

| Platform | Implementation | Extra dependency |
| --- | --- | --- |
| Windows | `CreateProcessW` starts `<system directory>\cmd.exe /d /s /c "<command>"`; the command is converted to UTF-16 (Unicode commands and paths work) | None (kernel32) |
| Linux | `clone` + `execve("/bin/sh", ["sh", "-c", command])` + `wait4` system calls | None (static) |
| macOS | libSystem `posix_spawn` + `waitpid` | libSystem (macOS has no stable system call interface) — **untested** |

- The child inherits stdin, stdout and stderr; the program waits for it.
- `shell(…)` returns the exit code; when `--run shell(…)` exits non-zero, the whole program exits with that code (127 if the shell cannot be started).
- On Linux / macOS a child killed by a signal reports 128 + the signal number.
- No privilege elevation is ever performed.

> ⚠️ **Shell injection**: the command is passed to `cmd.exe` or `/bin/sh` as-is, so `&`, `|`, `;`, `>`, `$()`, `%VAR%` and friends all take effect. Only run commands you fully trust, and **never put text from files, the network or user input into `shell(…)`**.

## runx.toml project file

```toml
[project]
name = "HelloWorld"
version = "0.0.1"
entry = "main.rux"

[build]
target = "native"
output = "build/HelloWorld.exe"
optimization = 2
auto_run = false
```

| Key | Default | Meaning |
| --- | --- | --- |
| `project.name` | (required) | Project name |
| `project.version` | `"0.0.1"` | Project version |
| `project.entry` | `"main.rux"` | Entry source file |
| `build.target` | `"native"` | `native` or `x86_64-windows`, `aarch64-windows`, `x86_64-linux`, `aarch64-linux`, `x86_64-macos`, `aarch64-macos` |
| `build.output` | `"build/<name>"` | Output path |
| `build.optimization` | `2` | `0` / `1` / `2` = Cranelift `none` / `speed` / `speed_and_size` |
| `build.auto_run` | `false` | Whether `runxc build` runs the native executable after a successful build |

- Relative paths are resolved against the directory that contains `runx.toml`.
- Unknown keys, wrong types and unsupported targets or optimization levels are reported with file, line and column.
- `auto_run` only controls whether the whole executable is run; it does not change `--run`. New projects default to `false` so nothing runs by accident.

## CLI

| Command | Meaning |
| --- | --- |
| `runxc <file.rux> [-o out]` | Compile a single file (never runs it) |
| `runxc new <name>` | Create a new project |
| `runxc init` | Create a project in the current directory (never overwrites `main.rux` or `runx.toml`) |
| `runxc build` | Build from `runx.toml`; runs the program if `auto_run = true` |
| `runxc build --no-run` | Build only |
| `runxc run` | Build and run (regardless of `auto_run`) and return the program's exit code |
| `runxc clean` | Remove only artifacts that have a matching runxc SHA-256 record |
| `runxc check [file.rux] [--message-format json]` | Report errors without generating code |

| Option | Meaning |
| --- | --- |
| `--target <target>` | Compilation target (overrides `build.target` in project mode) |
| `--emit exe\|obj\|ir` | Output kind (single-file mode) |
| `--linker <program>` | Linker to use |
| `-O <0\|1\|2>` | Optimization level (single-file default: 1) |
| `--verbose` | Show every compilation stage |
| `--quiet` | Hide compiler logs (errors and program output are kept) |
| `--debug` | Show detailed compiler debug information |
| `--no-color` | Disable ANSI colors (`NO_COLOR` is honored too) |
| `--version`, `--help` | Version and help |

- An old executable is **never** run after a failed build.
- Executables built for another platform are not run; runxc says so instead.
- Exit codes: success or the exit code of the program that was run; `1` for compile, link or configuration errors; `2` for command-line errors.

## Compiler output and logging

English is the only CLI language. Compiler logs and diagnostics go to **stderr** as `[ HH:MM:SS ] LEVEL Message` (local time, 24-hour clock). The program's own `io.print`, `io.write` and shell output goes to stdout unchanged: no timestamps, Unicode intact.

```text
[ 15:45:04 ] BUILD Compiling Demo v0.0.1 (main.rux) for x86_64-windows (x86_64, Windows), opt-level 2 (speed_and_size)
[ 15:45:04 ] LINK  Linked with link.exe in 37.3 ms
[ 15:45:04 ] OK    Built build\Demo.exe: 3,072 bytes (3.00 KiB), 47.0 ms total (compile 7.4 ms, link 37.3 ms)
[ 15:45:04 ] RUN   Running build\Demo.exe
你好，世界
[ 15:45:04 ] EXIT  Process exited with code 0 in 9.4 ms
```

| Level | Color | Used for |
| --- | --- | --- |
| `INFO` | blue | General information |
| `BUILD` | blue | Compilation stages |
| `LINK` | magenta | Linking |
| `OK` | green | Success |
| `WARN` | yellow | Warnings |
| `ERROR` | red | Errors |
| `RUN` | cyan | Starting the native program |
| `EXIT` | green / red | Program finished (green for exit code 0) |
| `DEBUG` | gray | Debug details (`--debug`) |

Times, file sizes, compile and link durations, exit codes and run times are all measured, never hard-coded. Colors are disabled automatically when stderr is not a terminal (redirected to a file, CI); `FORCE_COLOR=1` forces them. On Windows, ANSI virtual terminal processing is enabled on the console; if that fails, output is uncolored. Logging is part of runxc only — nothing is added to generated executables.

Diagnostics follow the Rust compiler's format, with error codes, source locations and suggestions:

```text
error[E0212]: expression statement has no effect
 --> main.rux:2:5
  |
2 |     1 + 2
  |     ^^^^^
  |
  = help: a statement must be a declaration, an assignment, `return` or a function call

[ 15:43:59 ] ERROR Could not compile `main.rux` due to 1 previous error
```

## VS Code extension

Located in [`editors/vscode`](editors/vscode) and packaged as `dist/runx-language-support-0.0.2.vsix`:

```powershell
code --install-extension dist\runx-language-support-0.0.2.vsix
```

- `.rux` syntax highlighting (`--init`, `--run`, `--main`, `--end`, functions, parameters, `return`, `->`, `shell`)
- Completion, hover, go to definition, outline and document symbols for user functions
- Diagnostics from `runxc check` (with `help:` suggestions); runx.toml detection, completion and documentation
- Auto-indentation, bracket matching, snippets
- Title bar buttons: **Build**, **Build Only**, **Run**, **Select Target**; **F5** builds and runs (**no** native breakpoint debugging)
- Honors Workspace Trust: untrusted workspaces never build or run native programs or shell commands

All building and running is done by runxc; the extension contains no runX interpreter.

## Compiler architecture

```text
runX source → Lexer → Parser → AST → semantic analysis / type checking → runX IR → Cranelift → object file → linker → native executable
```

- Every runX function becomes a real native function using the platform calling convention.
- All run directives are combined into `runx_main`; each platform has exactly one OS entry point.
- Unused functions and runtime pieces (for example the shell runtime when `shell` is unused) are never generated.
- Cranelift was chosen as the backend (pure Rust, nothing to install, easy cross-compilation); the front end is decoupled through its own IR, so an LLVM backend could be added later.

## Platform support and verification

Verified on Windows 11 x64 (`scripts\verify-cross.ps1`):

| Target | Object file | Link | Run |
| --- | --- | --- | --- |
| `x86_64-windows` | ✅ | ✅ MSVC `link.exe` | ✅ native |
| `aarch64-windows` | ✅ | ✅ `link.exe /MACHINE:ARM64` | ⚠️ **unverified** (no ARM64 Windows device) |
| `x86_64-linux` | ✅ | ✅ `rust-lld` (static) | ✅ WSL Ubuntu, native |
| `aarch64-linux` | ✅ | ✅ `rust-lld` (static) | ✅ `qemu-aarch64` emulation |
| `x86_64-macos` | ✅ | ⚠️ **unverified** (needs macOS) | ⚠️ **unverified** |
| `aarch64-macos` | ✅ | ⚠️ **unverified** (needs macOS) | ⚠️ **unverified** |

Producing an object file is **not** the same as full platform support: macOS and ARM64 Windows stay unverified until they run on real hardware. runxc itself has only been built and tested on Windows x64.

## Performance and binary size

Measured on this machine (Windows 11 x64 + WSL Ubuntu) with `scripts\benchmark.ps1` (release runxc, `-O 2`).

### Executable size (bytes)

| Program | x86_64-windows | aarch64-windows | x86_64-linux | aarch64-linux |
| --- | ---: | ---: | ---: | ---: |
| Hello World — v0.0.1 | 3,584 | 3,584 | 1,760 | 1,720 |
| Hello World — **v0.0.2** | **3,072** | **3,072** | **1,400** | **1,400** |
| Acceptance program (functions + shell) — v0.0.2 | 5,120 | 4,608 | 2,816 | 2,768 |
| Reference: Rust Hello World (`rustc -O`) | 130,560 | — | — | — |

### Compile time (Windows x86_64, mean of 20 runs)

| Step | Time |
| --- | ---: |
| hello.rux → object file | 13.3 ms |
| hello.rux → executable (including `link.exe`) | 48.3 ms |
| acceptance program → object file | 14.4 ms |
| acceptance program → executable (including `link.exe`) | 49.6 ms |

### Startup time (start to exit, mean of 200 runs)

| Program | Windows x86_64 | Linux x86_64 (WSL, ext4) |
| --- | ---: | ---: |
| Hello World v0.0.2 | 9.44 ms | 0.565 ms |
| Rust Hello World | 10.26 ms | — |
| `/bin/true` (reference) | — | 0.948 ms |

On Windows the figure is dominated by process creation itself.

### Memory (Linux x86_64 / WSL, peak RSS from `/usr/bin/time`)

| Program | KB |
| --- | ---: |
| Hello World v0.0.2 | 392 |
| Acceptance program v0.0.2 (including the `/bin/sh` child) | 1,884 |
| `/bin/true` (reference) | 1,536 |

Memory use on Windows has not been measured.

## Tests

```powershell
cargo test                                  # 129 Rust tests
cd editors\vscode; npm install; npm test    # 12 extension tests
.\scripts\verify-cross.ps1 -Qemu ~/runx-tools/qemu/ex/usr/bin/qemu-aarch64
```

| Suite | Count | Covers |
| --- | ---: | --- |
| Unit tests (`src/`) | 55 | Lexer, parser, type checker, IR, targets, `runx.toml`, artifact checks, log formatting |
| v0.0.1 end-to-end (`tests/e2e.rs`) | 23 | All 47 v0.0.1 tests are kept and pass (24 unit + 23 end-to-end) |
| v0.0.2 end-to-end (`tests/e2e_v002.rs`) | 40 | Functions, scopes, ABI, `--run` order, legacy syntax, shell, Unicode, dead-code removal, cross-architecture artifacts, `runx.toml`, `auto_run`, `--no-run`, exit codes, no stale runs, `clean` |
| Logging (`tests/e2e_logging.rs`) | 11 | Log format and timestamps, levels, `--quiet` / `--verbose` / `--debug`, color detection and `--no-color`, real file sizes, exit codes, untouched stdout |
| Cross-architecture (`tests/cross/`) | 10 programs | Objects and linking for all 6 targets; runs on Windows / Linux x86_64 / Linux ARM64 compared against expected output and exit codes |
| VS Code extension (`editors/vscode/test/`) | 12 | Symbols, command registration, Workspace Trust, completion, hover, definition, TextMate grammar (`vscode-textmate`) |

The extension tests use a mocked VS Code API and the official TextMate engine; the `.vsix` installs into VS Code 1.147, but interactive use in the editor has **not been checked manually**.

## Antivirus compatibility

Some antivirus products (for example Trend Micro PC-cillin) scan new executables for a few seconds, denying access meanwhile, and may even quarantine or wipe a freshly built small executable. runxc:

- Records the SHA-256 after linking (`<output>.sha256`) and checks it again before running; also verifies the PE / ELF / Mach-O structure and CPU architecture.
- Logs a `WARN` and retries temporary access denials up to 30 times (about 15 seconds).
- Reports clearly when an artifact disappeared, was modified or is damaged, stating that this is usually caused by antivirus software and not by a compile error.
- Never disables antivirus software, never edits exclusion lists, and never uses packing or obfuscation to avoid detection. If the problem persists, check the quarantine or exclude the build output directory yourself.

## Limitations and unfinished features

- No `if`, loops, comparison operators or booleans: recursion compiles to a native self-call, but a terminating recursive function cannot be written yet.
- No string concatenation, formatting, input, floating point, arrays or global variables.
- `--run` arguments cannot refer to variables.
- No stack overflow protection: infinite recursion crashes the program.
- Shell exit codes on Linux / macOS are 8-bit (0–255).
- A `\0` inside a string truncates a shell command.
- macOS linking and running (including shell) is untested; ARM64 Windows executables link but have not run on real hardware.
- runxc itself has only been built and tested on Windows x64; WSL has no Rust toolchain, so Linux is verified with cross-compiled executables.
- The VS Code extension has not been checked interactively in the editor; there is no native debugger.
- On Windows, programs that print switch the console code page to UTF-8 while they run and restore it on exit.
- Colored log output has been tested through forced colors (`FORCE_COLOR`) and piped output; it has not been inspected by eye in every terminal (Windows PowerShell console, Windows Terminal, VS Code, Linux, macOS).

## License

[MIT License](LICENSE)
