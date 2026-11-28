# runX

**runX — Write simply. Run natively.**

English · [繁體中文](README.md)

runX is an original programming language built from scratch. Source files use the `.rux` extension.
The compiler, **runxc**, is written in Rust and compiles **ahead of time**: [Cranelift](https://cranelift.dev/) generates native x86_64 and ARM64 machine code, which is linked into tiny native executables with no C runtime.

[![CI](https://github.com/eddiesu9420minecraft-wq/runX/actions/workflows/ci.yml/badge.svg)](https://github.com/eddiesu9420minecraft-wq/runX/actions/workflows/ci.yml)

> Current version: **v0.1.0-alpha** (first public alpha; same language features as v0.0.3. Apart from `--init` and `using`, the syntax may still change)

```rux
--init using io

int counter = 0

increment {
    counter += 1
}

factorial(int n) -> int {
    if n <= 1 {
        return 1
    }

    return n * factorial(n - 1)
}

--run increment

--main
    bool enabled = true

    if enabled {
        io.print("runX v0.0.3")
    }

    for i in 0..5 {
        io.print(i)
    }

    int x = 0

    while x < 3 {
        x += 1
    }

    io.print(x)
    io.print(counter)
    io.print(factorial(10))
--end
```

```text
runX v0.0.3
0
1
2
3
4
3
1
3628800
```

This output was printed by the 4,096-byte native executable (x86_64 Windows) that runxc built from the program above.

---

## Contents

- [Installing and building](#installing-and-building)
- [Quick start](#quick-start)
- [Language overview](#language-overview)
- [Control flow (v0.0.3)](#control-flow-v003)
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

Guides: [tutorial](docs/tutorial.en.md) · [CLI reference](docs/cli.en.md) · [UI runtime (reserved)](docs/ui-runtime.md) · [security](SECURITY.md).

The language specification ([docs/language-spec.md](docs/language-spec.md)), the compiler architecture document ([docs/architecture.md](docs/architecture.md)) and the release integrity record ([docs/release-integrity.md](docs/release-integrity.md)) are written in Traditional Chinese; the benchmark report ([docs/benchmark-v0.0.3.md](docs/benchmark-v0.0.3.md)) is in English.

---

## Installing and building

### Download (Windows x64)

- **Create Your World**: install runX from the "Developer tools" category; it can add `runxc` to your user PATH and keeps it updated.
- **GitHub Releases**: [download](https://github.com/eddiesu9420minecraft-wq/runX/releases) `runxc-<version>-x86_64-windows.zip` and verify it with `SHA256SUMS.txt` and the `.sig` signature (see [SECURITY.md](SECURITY.md)).

To link Windows executables, runxc still needs the linker from Visual Studio Build Tools (C++ workload) and the Windows SDK; without one, `--emit obj` produces an object file only.

### Building from source

| Tool | Purpose |
| --- | --- |
| Rust 1.85 or newer (with Cargo) | Build runxc |
| Windows: Visual Studio Build Tools ("Desktop development with C++") and the Windows SDK | Link Windows executables (`link.exe`, `kernel32.lib`) |
| Linux targets: `ld.lld`, or the `rust-lld` that ships with the Rust toolchain (found automatically) | Link ELF executables |
| macOS targets: `cc` on macOS | Link Mach-O executables |

```powershell
git clone https://github.com/eddiesu9420minecraft-wq/runX.git
cd runX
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
| Global variable | `int counter = 0` at the top level (the initial value must be a compile-time constant) |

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

- Parameters and return values can be `int`, `bool` or `string`; a function without a return type is `void`.
- Every function and the `--main` block has its own scope, and every `{ … }` block opens a nested one; global variables are visible everywhere.
- The compiler checks argument counts and types, return types, that **every path returns**, duplicate and undefined functions, and scope leaks.

### Types, variables and arithmetic

| Type | Meaning |
| --- | --- |
| `int` | 64-bit signed integer; `+ - * / %`, wrapping overflow, `/` truncates toward zero, `%` takes the sign of the dividend, division by zero is a runtime error (exit code 1) |
| `bool` | `true` / `false`; `!`, `&&`, `\|\|` (short-circuit) |
| `string` | Immutable UTF-8 string (using the type requires `--init using string`); `==` / `!=` compare contents |

Comparisons: `==`, `!=` (same type), `<`, `<=`, `>`, `>=` (`int`). No implicit conversions: write `if x != 0`, not `if x`.
Assignment: `x = 20`, `x += 5`, `x -= 2`, `x *= 3`, `x /= 2`, `x %= 5`.

### Standard library

| Function | Meaning |
| --- | --- |
| `io.print(x)` | Print an `int`, `bool` (`true` / `false`) or `string` and a newline |
| `io.write(x)` | Print without a newline |
| `string.len(s)` | Length in UTF-8 bytes |
| `shell(cmd)` | Run a shell command and return its exit code (requires `--init using shell`) |

## Control flow (v0.0.3)

```rux
if score >= 90 {
    io.print("A")
} else if score >= 60 {
    io.print("PASS")
} else {
    io.print("FAIL")
}

while i < 10 {           // the condition is re-evaluated every iteration
    i += 1
}

for i in 0..10 { }       // 0 to 9 (end excluded)
for i in 1..=10 { }      // 1 to 10 (end included)

for i in 0..100 {
    if i == 5 {
        continue         // next iteration
    }
    if i == 10 {
        break            // leave the innermost loop
    }
    io.print(i)
}
```

| Feature | Rules |
| --- | --- |
| Conditions | Must be `bool` (E0222) |
| Blocks | Every block is its own scope; it can read and modify outer variables and `return` |
| `for` ranges | `int` bounds, which can be variables or function results, **evaluated once on entry**; the loop variable is read-only; nothing runs when start > end; `..=` up to the largest `int` does not overflow; no array is created |
| `break` / `continue` | Apply to the innermost loop; using them outside a loop is E0223 |
| Return paths | Every reachable path of a non-void function must `return` (E0219) |
| Unreachable code | Warning W0002; the code is not compiled |
| Global variables | `int` / `bool` / `string`; compile-time constant initial values only (E0226) — the compiler never runs user functions or shell commands; stored in the native data section; globals that are never read are removed |
| Recursion | Native calls; Windows executables reserve an 8 MiB stack (like the Linux default); there is no runX stack-overflow check, the operating system terminates the program |

`if`, `while` and `for` compile directly to Cranelift basic blocks and conditional branches; nothing is simulated.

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

Located in [`editors/vscode`](editors/vscode) and packaged as `dist/runx-language-support-0.0.3.vsix`:

```powershell
code --install-extension dist\runx-language-support-0.0.3.vsix
```

- `.rux` syntax highlighting: directives, functions, parameters, `return`, `->`, `shell`, and in v0.0.3 `bool`, `true` / `false`, `if` / `else`, `while`, `for` / `in`, `break` / `continue`, comparison, logical, range (`..` / `..=`), `%` and compound assignment operators
- Global variables, parameters, block-scoped locals and read-only loop variables are recognized with the compiler's scoping rules (semantic tokens: globals carry `static`, loop variables `readonly`)
- Completion (functions, keywords, library members, the variables in scope at the cursor), hover (function signatures and variable kinds), go to definition (functions and variables), outline and document symbols (including global variables)
- Diagnostics from `runxc check` (with `help:` suggestions); runx.toml detection, completion and documentation
- Auto-indentation, bracket matching, snippets (`if`, `ifelse`, `ifelif`, `while`, `for`, `fori`, `func`, `funcr`, `funcrec`, `global`, …)
- Title bar buttons: **Build**, **Build Only**, **Run**, **Select Target**; **F5** builds and runs (**no** native breakpoint debugging)
- Honors Workspace Trust: untrusted workspaces never build or run native programs or shell commands

All building and running is done by runxc; the extension contains no runX interpreter, and its variable analysis only powers editor features — errors always come from the real compiler. The repository has no original image of the official logo, so the extension has no icon yet (not redesigned, as instructed).

## Compiler architecture

```text
runX source → Lexer → Parser → AST → semantic analysis / type checking → runX IR → Cranelift → object file → linker → native executable
```

- Every runX function becomes a real native function using the platform calling convention.
- All run directives are combined into `runx_main`; each platform has exactly one OS entry point.
- Unused functions and runtime pieces (for example the shell runtime when `shell` is unused) are never generated.
- Control flow is a structured IR that becomes Cranelift basic blocks and conditional branches; constant folding, constant-condition elimination and the removal of unreachable code and unused globals all preserve semantics (function side effects, shell calls, short-circuit evaluation).
- Cranelift was chosen as the backend (pure Rust, nothing to install, easy cross-compilation); the front end is decoupled through its own IR, so an LLVM backend could be added later.

## Platform support and verification

v0.0.3 verified on Windows 11 x64 (`scripts\verify-cross.ps1`: **178 PASS / 0 FAIL / 69 unverified**, 15 programs × 6 targets):

| Target | Object file | Link | Run |
| --- | --- | --- | --- |
| `x86_64-windows` | ✅ | ✅ MSVC `link.exe` | ✅ native |
| `aarch64-windows` | ✅ | ✅ `link.exe /MACHINE:ARM64` | ⚠️ **unverified** (no ARM64 Windows device) |
| `x86_64-linux` | ✅ | ✅ `rust-lld` (static) | ✅ WSL Ubuntu, native |
| `aarch64-linux` | ✅ | ✅ `rust-lld` (static) | ✅ `qemu-aarch64` emulation |
| `x86_64-macos` | ✅ | ⚠️ **unverified** (needs macOS) | ⚠️ **unverified** |
| `aarch64-macos` | ✅ | ⚠️ **unverified** (needs macOS) | ⚠️ **unverified** |

New cross-architecture programs in v0.0.3: the acceptance program; recursion (factorial, Fibonacci, GCD, mutual recursion, depth 20,000, 9-parameter recursion); control flow (`if` chains, short-circuit side effects, `break` / `continue`, nested loops, string equality); `i64` boundaries and `%` by zero.

Producing an object file is **not** the same as full platform support: macOS and ARM64 Windows stay unverified until they run on real hardware. runxc itself has only been built and tested on Windows x64.

## Performance and binary size

Measured on this machine (AMD Ryzen 7 7445HS, Windows 11 x64 + WSL 2 Ubuntu) with `scripts\benchmark.ps1`; runX always uses `-O 2` and is compared with the released v0.0.2 runxc from `dist/` and with equivalent Rust programs. Full report: [docs/benchmark-v0.0.3.md](docs/benchmark-v0.0.3.md).

### Executable size (bytes, x86_64-windows)

| Program | runX v0.0.2 | **runX v0.0.3** | Rust `rustc -O` | Rust size-tuned¹ |
| --- | ---: | ---: | ---: | ---: |
| Hello World | 3,072 | **3,072** | 130,560 | 108,544 |
| v0.0.2 acceptance program | 5,120 | **5,120** | — | — |
| v0.0.3 acceptance program | — | **4,096** | — | — |
| Factorial (recursive) | — | **3,072** | 131,072 | 110,080 |
| Loops (`for` + `while` + `break` / `continue`) | — | **3,584** | 131,584 | 110,080 |

¹ `-C opt-level=z -C panic=abort -C codegen-units=1 -C lto=fat -C strip=symbols`

Per target (v0.0.3): Hello World 3,072 / 3,072 / 1,400 / 1,400; v0.0.3 acceptance program 4,096 / 3,584 / 2,120 / 2,072 (x86_64-windows / aarch64-windows / x86_64-linux / aarch64-linux). v0.0.2 programs compile to exactly the same sizes with v0.0.3.

### Compile time (Windows x86_64, mean of 20 runs)

| Step | v0.0.2 | v0.0.3 |
| --- | ---: | ---: |
| hello.rux → object file | 15.3 ms | 15.6 ms |
| hello.rux → executable (including `link.exe`) | 54.5 ms | 54.4 ms |
| v0.0.3 acceptance program → object file | — | 17.0 ms |
| v0.0.3 acceptance program → executable | — | 55.4 ms |
| Reference: `rustc -O` on the equivalent factorial program | — | 164 ms |

Most of the time is `link.exe`; control flow did not make compilation slower (the differences are within noise).

### Start-up and memory

| Program | Windows start to exit (mean of 100) | Windows peak working set | Linux start to exit (WSL) | Linux max RSS |
| --- | ---: | ---: | ---: | ---: |
| Hello World v0.0.2 | 8.74 ms | 4,840 KB | 0.632 ms | 392 KB |
| Hello World v0.0.3 | 8.70 ms | 4,848 KB | 0.621 ms | 392 KB |
| Rust Hello World | 9.45 ms | 5,424 KB | — | — |
| `/bin/true` (reference) | — | — | 0.969 ms | 1,600 KB |

On Windows the time is dominated by process creation itself, and the peak working set mostly consists of loader and DLL pages.

### CPU-bound programs (Windows x86_64, median of 7 runs)

| Program | Result (runX = Rust) | runX v0.0.3 | Rust `-O` | runX / Rust |
| --- | --- | ---: | ---: | ---: |
| Prime counting (trial division below 1,000,000) | 78,498 | 118.4 ms | 99.2 ms | 1.19× |
| `fib(35)` (about 30 million recursive calls) | 9,227,465 | 60.9 ms | 27.2 ms | 2.24× |

The Rust versions read their inputs through `std::hint::black_box` and print their results so LLVM cannot compute them at compile time; both outputs are compared. On Linux x86_64 (WSL) runX takes 110.7–114.3 ms for primes and 55.3–56.9 ms for `fib(35)`. The `fib` gap comes mostly from LLVM inlining and unrolling the recursion, which Cranelift does not do. The loop and factorial programs finish in about 8 ms, which is almost entirely process start-up, so they are not reported as CPU figures.

## Tests

```powershell
cargo test                                  # 182 Rust tests
cd editors\vscode; npm install; npm test    # 21 extension tests
.\scripts\verify-cross.ps1 -Qemu ~/runx-tools/qemu/ex/usr/bin/qemu-aarch64
.\scripts\benchmark.ps1
```

| Suite | Count | Covers |
| --- | ---: | --- |
| Unit tests (`src/`) | 77 | Lexer, parser, type checker, IR, targets, `runx.toml`, artifact checks, log formatting; v0.0.3: operator precedence, control-flow syntax, types and scopes, return paths, globals, compile-time evaluation, constant folding, short-circuit IR |
| v0.0.1 end-to-end (`tests/e2e.rs`) | 23 | All 47 v0.0.1 tests are kept and pass |
| Logging (`tests/e2e_logging.rs`) | 11 | Log format and timestamps, levels, flags, colors, real file sizes, exit codes |
| v0.0.2 end-to-end (`tests/e2e_v002.rs`) | 40 | Functions, scopes, ABI, `--run`, legacy syntax, shell, `runx.toml`, `auto_run`, … |
| v0.0.3 end-to-end (`tests/e2e_v003.rs`) | 31 | bool, comparisons, logic, short-circuit side effects, reassignment, `%`, `i64` boundaries, if / nested if, while, for, empty ranges, break / continue, nested loops, block scopes, recursion and mutual recursion, stack overflow behavior, 8 MiB stack, globals, diagnostics and JSON, unreachable-code warnings, compatibility, cross-architecture artifacts, a project in a path with spaces |
| Cross-architecture (`tests/cross/`) | 15 programs | Objects and linking for all 6 targets; runs on Windows / Linux x86_64 / Linux ARM64 compared against expected output and exit codes |
| VS Code extension (`editors/vscode/test/`) | 21 | Symbol and scope analysis, semantic tokens, command registration, Workspace Trust, completion, hover, definition, TextMate grammar (`vscode-textmate`) |

All 129 Rust tests and 12 extension tests from v0.0.2 are kept. Only 4 expectations changed, and what they test is unchanged: `version_flag` now reads the version from Cargo instead of hard-coding 0.0.2; the other 3 changed because of v0.0.3 constant folding and the new `>` operator (`emit_ir` and `ir::arithmetic_ir_and_display`: the constant `1 + 2` is now folded, so they check the `add` / `mul` instructions through variables and `emit_ir` also checks the folded `const 3`; `lexer::v002_tokens`: `- >` is now `-` followed by `>`). The extension tests use a mocked VS Code API and the official TextMate engine; interactive use in the editor has **not been checked manually**.

## Antivirus compatibility

Some antivirus products (for example Trend Micro PC-cillin) scan new executables for a few seconds, denying access meanwhile, and may even quarantine or wipe a freshly built small executable. runxc:

- Records the SHA-256 after linking (`<output>.sha256`) and checks it again before running; also verifies the PE / ELF / Mach-O structure and CPU architecture.
- Logs a `WARN` and retries temporary access denials up to 30 times (about 15 seconds).
- Reports clearly when an artifact disappeared, was modified or is damaged, stating that this is usually caused by antivirus software and not by a compile error.
- Never disables antivirus software, never edits exclusion lists, and never uses packing or obfuscation to avoid detection. If the problem persists, check the quarantine or exclude the build output directory yourself.

## Limitations and unfinished features

- No string concatenation, formatting, input, floating point or arrays.
- Strings only support `==` / `!=`, not ordering.
- Global variables only take compile-time constant initial values.
- No runX stack-overflow check: overly deep recursion is stopped by the operating system's guard page (Windows `0xC00000FD`, Linux SIGSEGV) without a runX error message.
- The smallest `int` cannot be written as a single literal (write `-9223372036854775807 - 1`).
- Shell exit codes on Linux / macOS are 8-bit (0–255).
- A `\0` inside a string truncates a shell command.
- macOS is only verified up to object files (linking and running, including shell, are untested); ARM64 Windows executables link but have not run on real hardware.
- runxc itself has only been built and tested on Windows x64; WSL has no Rust toolchain, so Linux is verified with cross-compiled executables.
- The VS Code extension has not been checked interactively in the editor; there is no native debugger and no official logo icon.
- On Windows, programs that print switch the console code page to UTF-8 while they run and restore it on exit.
- Colored log output has been tested through forced colors (`FORCE_COLOR`) and piped output; it has not been inspected by eye in every terminal.
- The local `v0.0.2` tag does not match the released v0.0.2 packages (see [docs/release-integrity.md](docs/release-integrity.md)); the existing tag was not rewritten.

## License

[MIT License](LICENSE)
