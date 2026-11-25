# runX Language Support

VS Code support for the runX language (`.rux`), matching runX **v0.0.2**.

## Features

- Syntax highlighting: `--init using`, `--run`, `--main` … `--end`, function declarations, parameters, `return`, `->` return types, `shell(…)`
- **Completion**, **hover** (function signatures), **go to definition** (F12) and **outline / document symbols** for user functions
- **Diagnostics** from `runxc check --message-format json` (checks only; never builds or runs anything), including the compiler's `help:` suggestions
- **runx.toml**: project detection, key and `build.target` completion, hover documentation, configuration errors
- Auto-indentation, bracket matching and snippets (`--main`, `--run`, `func`, `funcr`, …)

## Building and running

Editor title bar buttons:

| Button | Action |
| --- | --- |
| Build | `runxc build` when a runx.toml is found (runs the program only if `auto_run = true`); otherwise compiles the single file |
| Build Only | `runxc build --no-run`; otherwise compiles the single file |
| Run | `runxc run`; for a single file, compiles and then runs the native program if compilation succeeded |
| Select Target | Choose the target platform and CPU architecture (also shown in the status bar) |

**F5** builds and runs. It is a shortcut only: **native breakpoint debugging is not available**.

All building and running is done by `runxc`; the extension contains no runX interpreter.

## Security

- Honors VS Code **Workspace Trust**: in an untrusted workspace the extension never builds, never runs native programs or shell commands, and ignores the workspace value of `runx.compilerPath`.
- `shell("…")` hands its command to the system shell when the compiled program runs. Never put untrusted text into a shell command.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `runx.compilerPath` | `runxc` | Path to the runxc compiler |
| `runx.diagnostics.onType` | `true` | Check for errors while typing |
