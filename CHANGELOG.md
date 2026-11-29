# 變更紀錄

## 未發布（`feat/debugger-lsp` 分支，尚未經人工審核，不是正式版本）

### 語言
- `const` 常數（頂層常數不佔資料空間；E0230）。
- 模組與多檔案程式：`--init using "lib/x.rux"`、`x.f()`、`x.NAME`（E0215、E0231、E0232、E0234）。
- C 互通：`extern "<函式庫或目的檔>" name(...) -> type`（E0235、E0236）。
- 陣列 `int[]` / `bool[]` / `string[]`、`[a, b]`、`a[i]`（範圍檢查）、`array.new/len/push`（E0237）。
- 結構 `struct`、`Name(a, b)`、`p.x`、`p.pos.x = v`（E0238）。
- 字串函式 `string.concat/byte/slice/from_int`。

### 工具
- Debug / Release 建置（`--profile debug`、`-g`）：Windows 產生 PDB（CodeView），Linux / macOS 產生 DWARF 4（macOS 另產生 `.dSYM`）。
- `runxc dap`：Windows x64 內建除錯器（Win32 除錯 API＋dbghelp），Linux / macOS 轉接 lldb-dap（gdb 為實驗性）。
- `runxc lsp`：診斷、懸停、跳到定義、尋找參考、重新命名、自動完成、文件符號、格式化。
- `runxc fmt`、`runxc test`、`runxc doctor`、`build --message-format json`。
- 實測效能資料：`docs/benchmark-v0.2.md`。

### 修正
- `runxc clean` 也會刪除 debug 產物（PDB、`.dSYM`），一樣只刪除有 SHA-256 紀錄且相符的檔案。

### 已知限制
- runX 不會釋放記憶體（陣列、結構與新字串在程式結束時才回收）。
- gdb DAP 後端無法在 runX 的靜態執行檔上設定中斷點；請使用 lldb-dap。gdb 不會被自動選用，只有 `RUNX_DAP_BACKEND=gdb` 才會使用（實驗性）。

## v0.1.0-alpha — 2026-11-28

第一個公開 Alpha 版（開源）。語言功能與 v0.0.3 相同。

### 新增
- 開源：MIT 授權，公開倉庫 `eddiesu9420minecraft-wq/runX`。
- 文件：語法教學（`docs/tutorial.md`、`docs/tutorial.en.md`）、CLI 文件（`docs/cli.md`、`docs/cli.en.md`）、安全性說明（`SECURITY.md`）、發布流程（`RELEASING.md`）。
- 測試 `tests/docs_examples.rs`：教學中每段 runX 程式都必須能編譯，其中 3 段會實際建置、執行並比對輸出。
- **預留 Rust 原生 UI Runtime 介面**：`ui` 成為保留的函式庫名稱，`--init using ui` 或 `ui.…` 回報新診斷 `E0229`（設計草案見 `docs/ui-runtime.md`）。**目前沒有任何 GUI 功能。**
- GitHub Actions：Windows x64、Linux x64、macOS ARM64、macOS x64 自動編譯與測試；VS Code 擴充套件測試；相依套件安全稽核；推送版本標籤時自動建置發布草稿。
- 發布檔附 `SHA256SUMS.txt` 與 minisign 數位簽章（Pikara 發布金鑰）。
- 可透過 Create Your World 安裝與更新。

### 變更
- 版本號 0.1.0-alpha。
- Git 歷史的作者資訊改為 `pikara`（GitHub noreply 位址），既有標籤 v0.0.1～v0.0.3 重新建立在改寫後的提交上（內容不變），對照見 `docs/release-integrity.md`。

## v0.0.3 — 2026-11-25

控制流程更新。

### 語言
- **`bool` 型別**：`true`、`false`；`!`、`&&`、`||`（真正的短路求值，右運算元的副作用只在需要時發生）；不會在 `int` 與 `bool` 之間隱含轉型
- **比較運算子**：`==`、`!=`（`int`、`bool`、`string`；字串比較內容而不是位址）、`<`、`<=`、`>`、`>=`（`int`）；比較不可連鎖
- 明確的運算子優先順序：`||` < `&&` < 比較 < `+ -` < `* / %` < 一元 `- !`（既有四則運算順序不變）
- **重新指定與複合指定**：`x = …`、`+=`、`-=`、`*=`、`/=`、`%=`；靜態型別檢查
- **整數餘數 `%`**：符號與被除數相同；`% 0` 在執行期回報 `remainder by zero` 並以 1 結束；`MIN % -1 == 0`
- **`if` / `else if` / `else`**：巢狀、獨立區塊作用域、可修改外層變數、可在區塊內 `return`
- **`while`**：每次迭代重新計算條件
- **`for i in a..b` / `for i in a..=b`**：端點只求值一次、唯讀的迴圈變數、空範圍不執行、`..=i64::MAX` 不會溢位、不建立陣列
- **`break` / `continue`**：作用於最內層迴圈；迴圈外使用是編譯錯誤
- **全域變數**：`int` / `bool` / `string`，初始值為編譯期常數，存放在原生資料區
- 回傳路徑檢查：非 void 函數的每條可到達路徑都必須 `return`
- 無法到達的程式碼警告（`return`、`break`、`continue`、所有分支都離開的 `if` 之後）
- `io.print` / `io.write` 支援 `bool`（輸出 `true` / `false`）；函數參數與回傳值支援 `bool`

### 編譯器
- AST、Typed AST 與 IR 加入結構化控制流程；Cranelift 後端以基本區塊、`brif` 與跳躍產生原生控制流程圖（不模擬執行）
- 巢狀作用域、全域變數解析、`for` 迴圈變數唯讀檢查
- 編譯期常數求值（`const_eval`）：只用於沒有副作用的運算式，環繞語意與機器碼一致
- 最佳化：常數摺疊、常數條件消除、無法到達的指令移除、未使用的函數與全域變數移除；其餘交給 Cranelift
- 新執行期函式 `__runx_str_eq`（只在使用字串比較時產生）
- Windows 執行檔保留 8 MiB 主執行緒堆疊（`/STACK`，與 Linux 預設一致；檔案大小不變）
- 新診斷：E0110、E0111、E0222–E0228；E0109、E0219、W0002 擴充；全部附 `= help:` 建議
- 版本號 0.0.3

### VS Code 擴充套件 0.0.3
- `bool`、`true` / `false`、`if` / `else`、`while`、`for` / `in`、`break` / `continue`、比較、邏輯、範圍、`%` 與複合指定運算子的高亮
- 依編譯器規則辨識全域變數、參數、區塊區域變數與唯讀迴圈變數：語意標記、Hover、跳轉、作用域內的變數補全
- 大綱顯示全域變數
- 新片段：`if`、`ifelse`、`ifelif`、`while`、`for`、`fori`、`funcrec`、`global`
- `if` / `else` / `while` / `for` 不再可能被誤判為函數宣告
- 尚未整合官方 Logo：專案中沒有原始圖檔，依指示不自行設計

### 驗證
- Rust 測試 182 個（v0.0.2 的 129 個全部保留；新增 22 個單元測試、31 個 v0.0.3 端到端測試），擴充套件測試 21 個（保留 12 個）
- 跨架構：178 PASS / 0 FAIL / 69 未驗證（ARM64 Windows 只驗證到連結；macOS 只驗證目的檔）
- 效能報告：[docs/benchmark-v0.0.3.md](docs/benchmark-v0.0.3.md)

### 發布紀錄檢查
- 本機 `v0.0.2` Tag（附註 Tag，指向 `0ed0bba`）與 `dist/` 中發布的 v0.0.2 套件不一致：套件是在之後的修正提交 `48e1a29`（英文 CLI 與日誌）建置的。詳見 [docs/release-integrity.md](docs/release-integrity.md)。依指示未改寫既有 Tag。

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
