# Changelog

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
