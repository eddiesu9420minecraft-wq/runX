# 變更紀錄

## v0.0.2 — 2026-11-25

### 修正：英文 CLI 與編譯器日誌
- runxc 所有使用者可見的文字（CLI、`--help`、語法／型別錯誤、警告、`runx.toml` 設定錯誤、連結器錯誤、專案建立與清理、防毒軟體干擾提示）統一為英文；錯誤碼與位置不變
- 診斷訊息採用 Rust 編譯器格式，修正建議改為獨立的 `= help:` 行（`check --message-format json` 新增 `help` 欄位）
- 新增統一的日誌模組：`[ HH:MM:SS ] LEVEL Message`（INFO、BUILD、LINK、OK、WARN、ERROR、RUN、EXIT、DEBUG），寫到 stderr
- 顯示實際量測的編譯耗時、連結耗時、輸出檔案大小、目標平台與 CPU 架構、最佳化等級、程式結束碼與執行耗時
- 新增 `--verbose`、`--quiet`、`--debug`、`--no-color`；自動偵測 ANSI 顏色（`NO_COLOR`、`FORCE_COLOR`、Windows 虛擬終端處理）
- 使用者程式的 stdout（`io.print`、`io.write`、Shell）不加時間戳；產生的原生程式不含任何日誌程式碼
- VS Code 擴充套件介面與診斷改為英文，並顯示 `help:` 建議
- 新增英文 README（`README.en.md`）
- 新增 11 個日誌測試（Rust 測試共 129 個）

### 語言
- **自訂函數**：`名稱(參數) -> 回傳型別 { … }`，不使用 `fn` 等關鍵字；無參數函數可省略括號
- `int` / `string` 參數與回傳值；未宣告回傳型別即為 void；`return`
- 獨立的函數作用域、前向引用、互相呼叫、遞迴的底層機制
- **`--main` … `--end`** 主要程式區塊（每份程式最多一個，可省略）
- **單行 `--run`**：`--run 函數`、`--run 函數(參數)`、`--run shell("…")`
- 所有 `--run` 與 `--main` 依原始碼順序執行，整合在同一個原生進入點
- 已淘汰：v0.0.1 的多行 `--run` … `--end`（仍可使用，顯示警告 W0001）
- 名為 `main` 的函數是普通函數，不會自動執行

### 標準函式庫
- 新增 `shell` 函式庫：`shell(cmd) -> int`
  - Windows：`CreateProcessW` + 系統目錄的 `cmd.exe`，UTF-16 指令
  - Linux：`clone` + `execve("/bin/sh")` + `wait4` 系統呼叫
  - macOS：libSystem `posix_spawn` + `waitpid`（未測試）

### 編譯器
- AST / Typed AST / IR 加入函數、參數、呼叫、return、作用域與執行指令
- 每個函數都編譯成原生函數，遵守平台呼叫慣例
- 只產生用到的執行期與可到達的函數（Hello World 變得更小）
- 新診斷：E0106、E0108、E0109、E0213、E0214、E0216–E0221、W0001、W0002
- 最佳化等級對應 Cranelift `opt_level`（`-O 0|1|2`）

### 專案系統與 CLI
- `runx.toml`（serde + toml）：`[project]` name / version / entry；`[build]` target / output / optimization / auto_run
- `runxc new`、`init`、`build`、`build --no-run`、`run`、`clean`、`check [--message-format json]`
- 編譯失敗絕不執行舊產物；跨平台產物不會被執行；傳遞被執行程式的結束碼
- 產物的 SHA-256 紀錄、PE / ELF / Mach-O 結構驗證、防毒掃描造成的暫時性存取錯誤有限重試

### VS Code 擴充套件 0.0.2（新）
- 語法高亮、自動補全、Hover、跳轉、大綱、`runx.toml` 支援、錯誤診斷
- Build / Build Only / Run / Select Target 按鈕與 F5；遵守 Workspace Trust

### 驗證
- 116 個 Rust 測試（含 v0.0.1 的全部 47 個）、12 個擴充套件測試
- 跨架構：113 PASS / 0 FAIL / 44 未驗證（ARM64 Windows 與 macOS 未實際執行）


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
