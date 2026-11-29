# 測試報告：v0.2 開發版（`feat/debugger-lsp`，未發布）

日期：2026-11-28。所有結果都是實際執行的結果；沒有執行的項目明確標示。

## 1. 自動化測試

本機（Windows 11，Ryzen 7 7445HS，`cargo test --release`，提交 `5dbc2f8`）：**224 個 Rust 測試全部通過**。

| 測試檔 | 數量 | 內容 |
| --- | --- | --- |
| 單元測試（`src/`） | 87 | 詞法、語法、型別檢查、IR、格式化、DAP 運算式求值、訊息框架、UTF-16 位置換算 |
| `tests/e2e.rs`、`e2e_v002.rs`、`e2e_v003.rs`、`e2e_logging.rs`、`docs_examples.rs` | 107 | 既有的 v0.0.x 端對端與教學範例測試（回歸測試，全部維持通過） |
| `tests/e2e_v004.rs` | 12 | 常數、模組（含循環引用、錯誤指向模組檔案）、C 互通（MSVC `cl` 目的檔、kernel32）、陣列（排序、push、參考語意、索引只計算一次、執行期錯誤與結束碼）、結構、字串函式；每個測試都實際建置並執行原生程式 |
| `tests/dap.rs` | 2 | 真實除錯工作階段：中斷點命中、呼叫堆疊、區域變數、Watch、Step Over / Out / Into、程式輸出、結束碼；建置失敗時 launch 回報錯誤 |
| `tests/lsp.rs` | 5 | 真實 LSP 工作階段：診斷（含修正後消失、語法錯誤不連鎖）、懸停、跳到定義、參考、重新命名、自動完成、文件符號、格式化、跨模組 |
| `tests/tooling.rs` | 8 | Debug / Release 輸出與 JSON、`clean`、`test`、`fmt`、`doctor`；每種目的檔格式的除錯區段；CodeView 名稱與重定位；DWARF 行號表 |
| `tests/robustness.rs` | 3 | 4 000 個隨機變異程式（固定亂數種子）通過整個編譯器不 panic；極端輸入；`runxc` 執行檔對深層巢狀輸入回報 E0112 |

VS Code 擴充套件的 node 測試：本機 22 個（4 個 grammar 測試因本機未安裝 `vscode-textmate` 而略過，CI 會執行）。

## 2. CI（GitHub Actions，Draft PR #1）

執行 `46129018553`（提交 `f2b2f4c`）：

| 工作 | 結果 |
| --- | --- |
| test (windows-x64) | 成功（內建除錯器的 DAP 測試必須執行） |
| test (linux-x64) | 成功 |
| test (macos-arm64) | 成功（Xcode lldb-dap 的 DAP 測試必須執行） |
| test (macos-x64) | 成功 |
| debugger (linux-x64, lldb-dap) | 成功（lldb-dap 18 完整工作階段） |
| debugger (linux-x64, gdb) | 已從 PR 的 CI 移除（只在手動執行時跑）。先前的結果：**失敗**——gdb 15 的 DAP 無法在 runX 靜態執行檔設定中斷點：`Cannot access memory`。gdb 不再被自動選用。 |
| VS Code extension tests | 成功 |
| dependency audit | 成功 |

## 3. 實機驗證（手動，結果已記錄）

| 平台 | 驗證內容 | 結果 |
| --- | --- | --- |
| Windows 11 x64 | 用系統 `dbghelp.dll` 讀取 runX 產生的 PDB：函數、行號表、REGREL32 區域變數 | 正確 |
| Windows 11 x64 | `runxc dap`：遞迴 `fib` 中斷點、Step Over / Into / Out、模組檔案中的中斷點、陣列與結構顯示、Watch、堆疊溢位例外 | 正確 |
| Linux（WSL2 Ubuntu 26.04） | lldb 21：`b fib.rux:9`、`bt`、`frame variable`（`n`、`a`、`b`、`string`、`bool`） | 正確 |
| Linux（WSL2） | 陣列程式、執行期錯誤結束碼 1、out of memory | 正確（發現並修正 mmap 第 6 個參數的錯誤） |
| macOS 27.0.1，Apple M2 | arm64 與 x86_64（Rosetta）：`cc` 連結＋`dsymutil`，lldb 斷點落在正確函數、變數位置 `DW_OP_fbreg` | 正確（發現並修正 Mach-O DWARF 位址重定位錯誤） |
| macOS，Apple M2 | 陣列、結構、字串程式輸出 | 正確 |
| macOS，Apple M2 | **透過 SSH 實際執行 lldb 除錯** | **未執行**：系統的開發者模式關閉（`DevToolsSecurity -status`），開啟需要使用者以管理員執行 `sudo DevToolsSecurity -enable`。macOS 上的實際除錯由 CI runner 驗證。 |

## 3.1 在 Create Your World Studio 中的實際使用（CYWS 工作階段回報）

CYWS 提交 `8827965`，使用本分支 `c8c94f7` 的 runxc（以 `CYWS_RUNXC` 指定），在 Windows 上的 CYWS 視窗中：GUI 測試 46/46 通過——編輯 RunX 專案、建置並執行；點擊邊欄設定中斷點後開始除錯，停在 `add` 的 `int sum = a + b`（a=0、b=1）；呼叫堆疊顯示 `add` 與 `--main`；Watch `a * 10 + b` = 1；Step Over 後 sum=1；Continue 停在下一次呼叫（a=1、b=2）；停止後工作階段結束。輸入時 LSP 即時顯示診斷。無介面的 `cyws debug -b main.rux:4 --watch …` 也可運作。回報中沒有 runxc 錯誤。**未測試**：在 CYWS 中於 macOS / Linux 除錯（Mac 的開發者模式關閉）。

## 4. 本次修正的錯誤

| 錯誤 | 影響 | 修正 |
| --- | --- | --- |
| 深層巢狀或超長運算式使 `runxc` 堆疊溢位當掉（v0.1.0-alpha 既有） | 20 000 層括號、3 000 層 `if`、20 萬項加法 | 解析器回報 E0112；編譯器在 256 MiB 堆疊的執行緒執行 |
| Mach-O DWARF 位址錯誤（開發中發現） | macOS 中斷點落在錯誤函數 | 改用與 clang 相同的區段重定位 |
| Linux `mmap` 第 6 個參數未設定（開發中發現） | Linux 陣列配置失敗 | 匿名對應的 fd 傳 0，使 offset 為 0 |
| 單步進入函數時停在參數存入之前 | 參數值顯示為垃圾值 | 序言有獨立的行號列 |
| 在函數結尾的 `return` 行單步時停在 epilogue | 堆疊已拆除、只剩一個框架 | 只在相同框架、不同行時停下 |
| `runxc clean` 在 macOS 留下空的 `build/debug` | — | 刪除 `.dSYM` 後再刪除資料夾 |
| DAP 轉接在除錯器不結束時永遠等待 | CI 卡住 40 分鐘 | 有時限地等待並結束後端 |
| `io.print` 接受任何型別 | 加入陣列後會輸出指標 | 只接受 `int`、`bool`、`string`（E0206） |

## 5. 尚未完成 / 已知限制

- runX 不會釋放記憶體（字串基準測試峰值約 150 MiB）。
- gdb DAP 後端無法使用（已隔離：不會自動選用，只能以 `RUNX_DAP_BACKEND=gdb` 明確指定）；ARM64 Windows 沒有內建除錯器；條件中斷點、修改變數、attach 尚未支援。
- 結構不能跨模組使用；不能從外部指定模組的全域變數；陣列元素只能是基本型別。
- Linux 的 C 互通不能使用依賴 libc 的函式（runX 程式是不依賴 libc 的靜態執行檔）。
- 效能數據見 `docs/benchmark-v0.2.md`。
