# Changelog

## 0.0.3 — 2026-11-25

Matches runX v0.0.3 (control flow).

- Highlighting for `bool`, `true` / `false`, `if` / `else`, `while`, `for` … `in`, `break` / `continue`, comparison (`==` `!=` `<` `<=` `>` `>=`), logical (`&&` `||` `!`), range (`..` `..=`), remainder (`%`) and compound assignment (`+=` `-=` `*=` `/=` `%=`) operators
- Scope-aware variable analysis: global variables, parameters, block-scoped locals and read-only `for` variables
- Semantic highlighting of variables (globals carry the `static` modifier, loop variables `readonly`)
- Hover and go to definition (F12) for variables; completion of the variables in scope at the cursor and of the new keywords
- Global variables in the outline / document symbols
- Snippets: `if`, `ifelse`, `ifelif`, `while`, `for`, `fori`, `funcrec`, `global`; `funcr` offers `bool`
- `if` / `else` / `while` / `for` lines are never mistaken for function declarations

## 0.0.2 — 2026-11-25

First release, matching runX v0.0.2.

- `.rux` syntax highlighting: `--init`, `--run`, `--main`, `--end`, function declarations and parameters, `return`, `->`, `shell`
- Completion, hover, go to definition, outline and document symbols for user functions
- Compiler diagnostics (including `help:` suggestions) via `runxc check --message-format json`
- runx.toml detection, key completion, hover documentation and configuration errors
- Editor title buttons: Build, Build Only, Run, Select Target; F5 builds and runs
- Honors Workspace Trust: untrusted workspaces never build or run
- Auto-indentation, bracket matching and snippets
- All user-facing text is in English
