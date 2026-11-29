# 除錯 runX 程式（開發中，`feat/debugger-lsp` 分支）

runX 的除錯分成兩部分：**編譯器產生真正的除錯資訊**，以及 **`runxc dap`**（Debug Adapter Protocol 伺服器）把除錯器接到編輯器（Create Your World Studio、VS Code 或任何支援 DAP 的 IDE）。

## 1. Debug 與 Release 建置

| | Debug（`runxc build --profile debug`，單檔 `runxc f.rux -g`） | Release（預設，`--release`） |
| --- | --- | --- |
| 最佳化 | opt-level 0 | `runx.toml` 的 `optimization`（預設 2） |
| 區域變數 | 每個變數一個固定的堆疊位置（frame pointer 相對位址），除錯器隨時讀得到目前的值 | Cranelift SSA 變數（放在暫存器，不保證可讀） |
| Frame pointer | 一律保留（RBP / x29），用來走訪呼叫堆疊 | 依 Cranelift 預設 |
| 除錯資訊 | Windows：CodeView（`.debug$S`、`.debug$T`）→ `link.exe /DEBUG:FULL` 產生 **PDB**；Linux：**DWARF 4** 留在 ELF 中；macOS：DWARF 4 + **`dsymutil`** 產生 `.dSYM` | 無 |
| 輸出位置 | `build/debug/<名稱>`（加上 `.pdb` / `.dSYM`） | `runx.toml` 的 `build.output` |

除錯資訊內容：每個函數（`S_GPROC32` / `DW_TAG_subprogram`，名稱是原始碼名稱，模組函數是 `util.add`，`--main` 是 `runx_main`）、每條陳述句的行號（多檔案程式的每個檔案都有自己的檔案項目，CodeView 附 SHA-256）、參數與區域變數（`S_REGREL32` / `DW_OP_fbreg`）、全域變數（`S_GDATA32` / `DW_OP_addr`），以及型別：`int`、`bool`、`string`（`ptr` + `len`）、陣列（指向 `{ len, cap, data }` 的指標）、結構（指向欄位的指標）。函數的序言（prologue）有自己的行號列，所以「在函數宣告行設中斷點」會停在參數已存好之後。

`runxc clean` 只刪除有 runxc SHA-256 紀錄且內容相符的 release 與 debug 產物（含 PDB）以及對應的 `.dSYM`。

## 2. `runxc dap`

```text
runxc dap        # stdin / stdout，Content-Length 格式的 DAP 訊息
```

`launch` 的參數：

| 參數 | 說明 |
| --- | --- |
| `program` | `.rux` 檔案、專案資料夾或 `runx.toml`（必填） |
| `cwd` | 程式的工作目錄（預設為專案根目錄） |
| `stopOnEntry` | `true`：在 `--main` 第一行停下 |

`launch` 會先以 debug profile 建置（編譯器訊息以 `output` 事件、category `console` 送出；建置失敗時 `launch` 回應 `success: false`），再啟動程式。

### 後端

| 平台 | 除錯器 | 說明 |
| --- | --- | --- |
| Windows x64 | **runxc 內建引擎** | Win32 除錯 API（`CreateProcessW(DEBUG_ONLY_THIS_PROCESS \| CREATE_NO_WINDOW)`、`WaitForDebugEvent`、軟體中斷點 `int3`、單步旗標）＋系統的 `dbghelp.dll` 讀取 PDB（函數、行號表、區域變數、全域變數、型別）。程式的輸出透過管線轉成 `output` 事件，不會開啟任何主控台視窗。不需要安裝任何東西。 |
| macOS | `lldb-dap`（Xcode，`xcrun -f lldb-dap`） | runxc 先建置，再把 DAP 訊息轉給 lldb-dap。透過 SSH 或沒有 GUI 時，系統需要開啟開發者模式（`sudo DevToolsSecurity -enable`，需要管理員；`runxc doctor` 會檢查）。 |
| Linux | `lldb-dap`（LLVM） | 同上。`gdb --interpreter=dap` 可以用 `RUNX_DAP_BACKEND=gdb` 指定，但**目前是實驗性、只在明確指定時使用**（不會自動選用）：gdb 15 在 runX 的靜態執行檔上設定中斷點會失敗（`Cannot access memory`）。CI 只在手動執行（workflow_dispatch）時跑 gdb 工作，且允許失敗。 |

`RUNX_DAP_BACKEND`（`native`、`lldb-dap`、`gdb` 或 DAP 伺服器路徑）可以覆寫自動選擇；`RUNX_DAP_TRACE=1` 把內建引擎的內部動作輸出到 stderr。

### 支援的功能（內建引擎）

- **中斷點**：行中斷點（停在該行或之後第一行有程式碼的位置；一行有多段程式碼時每段都設）。
- **Continue / Step Over（next）/ Step Into（stepIn）/ Step Out / Pause**：以原始碼行為單位。Step Over 在目前函數的其他行與返回位址設暫時中斷點，只有相同堆疊框架的命中才算（遞迴正確）；Step Into 逐指令執行，進入 runX 函數時停在序言之後，執行期與 kernel32 等沒有行號的程式碼會直接跑完；Step Out 在返回位址停下。
- **Call Stack**：沿 frame pointer 鏈走訪；`--main` 顯示為 `--main`，模組函數顯示為 `util.add`。
- **Variables**：每個框架的 Locals 與 Globals。`int`、`bool`、`string`（引號與跳脫）、陣列（`[1, 2, 3] (len 3)`，最多讀 10 000 個元素）、結構（`Point { x: 1, y: 2 }`）。
- **Watch / Hover / Debug Console（evaluate）**：runX 運算式，由 runX 自己的詞法與語法分析器解析：變數、字面值、算術（環繞語意）、比較、`&&` `||` `!`、`string.len(s)`、`a[i]`、`p.x`、`util.total`。**不會呼叫任何函數**（避免副作用）。
- **例外**：存取違規、堆疊溢位等會以 `stopped`（reason `exception`）回報；程式結束時送出 `exited`（結束碼）與 `terminated`。

### 限制

- 只有 Windows x64 有內建引擎（ARM64 Windows 沒有）；條件中斷點、修改變數值、附加到執行中的程式（attach）尚未支援。
- 區塊作用域：同一個函數中遮蔽的同名變數會同時列出；離開區塊的變數仍顯示最後的值。
- 實測紀錄見 `docs/test-report-v0.2-dev.md`。
