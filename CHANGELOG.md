# 變更紀錄

## v0.0.1 — 2026-11-25

首個版本。

### 語言
- `--init using <函式庫>` 初始化指令；`--run` … `--end` 程式區塊
- 型別 `int`（64 位元有號整數）與 `string`（UTF-8）
- 變數宣告與重新指定
- 四則運算 `+ - * /`、一元負號、括號
- `//` 註解、字串跳脫字元

### 標準函式庫
- `io.print`、`io.write`
- `string.len`

### 編譯器 runxc
- 自製 Lexer、Parser、AST、靜態型別檢查
- 與架構無關的 runX IR（`--emit ir`）
- Cranelift 原生後端，支援 x86_64 與 ARM64，輸出 COFF / ELF / Mach-O
- 產生的程式不依賴 C 執行期
- 自動尋找連結器：MSVC `link.exe`、`ld.lld`、`rust-lld`、macOS `cc`
- 帶錯誤碼與行列位置的編譯錯誤
- CLI：`-o`、`--target`、`--emit`、`--linker`、`--version`、`--help`

### 驗證
- 已實際執行：x86_64 Windows、x86_64 Linux（WSL）、ARM64 Linux（qemu）
- 已連結但未執行：ARM64 Windows
- 僅驗證目的檔：x86_64 / ARM64 macOS
