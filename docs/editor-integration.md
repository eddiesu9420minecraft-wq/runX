# Editor integration: LSP, DAP and machine-readable CLI (development branch)

Everything an IDE needs is in the `runxc` executable, so Create Your World Studio
(CYWS), VS Code or any other editor uses the same compiler front end as the command
line. All protocols use stdin / stdout with `Content-Length` framing.

## Language server — `runxc lsp [--stdio]`

LSP 3.17 subset; positions are UTF-16 (`positionEncoding: "utf-16"`), full text sync.

| Feature | Notes |
| --- | --- |
| `textDocument/publishDiagnostics` | on open / change; `code` = runX code (`E0206`, `W0002`, …), `source: "runxc"`, help text appended as `help: …`. Errors inside an imported module are published for that module's URI. Lexer/parser errors only (no cascade) while the file does not parse. |
| `hover` | type of a variable (`int x`, local / parameter / global / constant, with the enclosing function), signature of a function (`util.add(int a, int b) -> int`), struct layout, standard library docs, keywords and directives |
| `definition` | also into module files |
| `references`, `documentHighlight` | |
| `prepareRename`, `rename` | names defined in the file or its modules; edits grouped by URI; keywords are rejected |
| `completion` | trigger `.` and `-`: keywords, types, directives (`--init using`, `--main`, …), libraries, `io.` / `string.` / `array.` members, `module.` members, functions, globals, constants, and the locals visible in the enclosing function or `--main` |
| `documentSymbol` | functions, globals, constants, `--main` |
| `formatting` | `runxc fmt` (whitespace only; refuses files with lexical errors) |

Imported modules are read from open documents first, then from disk.

## Debug adapter — `runxc dap`

See `docs/debugging.md` (Traditional Chinese) for the full description. Contract:

- `initialize` → capabilities (`supportsConfigurationDoneRequest`, `supportsEvaluateForHovers`, `supportsTerminateRequest`). Send `pathFormat: "path"` (lldb-dap requires it).
- `launch { program, cwd?, stopOnEntry? }` → builds the debug profile, then starts the program; then event `initialized`.
- `setBreakpoints { source: { path }, breakpoints: [{ line }] }` → `{ id, verified, line }` (line may move to the next line with code).
- `configurationDone` → the program runs.
- Events: `stopped { reason: breakpoint | step | pause | exception, threadId, hitBreakpointIds? }`, `output { category: stdout | stderr | console }`, `exited { exitCode }`, `terminated`.
- `threads`, `stackTrace`, `scopes` ("Locals", "Globals"), `variables { name, value, type }`, `evaluate { expression, frameId, context }`, `continue`, `next`, `stepIn`, `stepOut`, `pause`, `disconnect` / `terminate`.

## Machine-readable CLI

| Command | stdout |
| --- | --- |
| `runxc check [FILE] --message-format json` | `{"diagnostics":[{file, severity, code, message, help, line, column, length}]}` |
| `runxc build [--profile debug\|release] --message-format json` | success: `{"success":true,"profile","target","artifact","debugSymbols","size","sha256","compileMs","linkMs","totalMs","diagnostics":[…]}`; failure: `{"success":false,"profile","error","diagnostics":[…]}` (the program is never run in JSON mode) |
| `runxc test [FILTER] [--profile …] --message-format json` | `{"tests":[{name, passed, exitCode, compileMs, runMs, message, stdout}],"passed","failed","totalMs"}` — tests are `tests/**/*.rux`; a test passes when it exits with the code in `<name>.code` (default 0) and, if `<name>.out` exists, prints exactly that |
| `runxc fmt [FILES] [--check] --message-format json` | `{"files","formatted"\|"unformatted":[…],"errors"}`; `runxc fmt --stdin` writes the formatted text to stdout |
| `runxc doctor --message-format json` | `{"version","host","ok","checks":[{name, status: ok\|warning\|error, detail}]}` — runxc, host, linker, debugger backend, dsymutil / developer mode (macOS), ptrace (Linux), project |

Columns in `check`/`build` JSON are 1-based Unicode characters (LSP converts to
UTF-16 itself). Exit codes: 0 success, 1 compile/test failure, 2 bad command line.
