# runxc 編譯器架構（v0.0.2）

## 編譯管線

```text
 .rux 原始碼
    │  lexer.rs      詞法分析：Token + 行列位置
    ▼
 Token
    │  parser.rs     遞迴下降語法分析（含錯誤復原）；產生已淘汰語法的警告
    ▼
 AST（ast.rs）       Program { inits, functions, entry, body }
    │  typeck.rs     語意分析 + 靜態型別檢查（兩階段：先收集函數簽章，再檢查本體）
    ▼
 Typed AST           TypedProgram { functions, locals, body }
    │  ir.rs         降轉為與架構無關的 runX IR；移除無法到達的函數
    ▼
 runX IR             IrModule { strings, functions, locals, vregs, body }
    │  codegen/      Cranelift：每個函數 → 原生函數；執行期只產生用到的部分
    ▼
 目的檔              COFF / ELF / Mach-O（cranelift-object）
    │  linker.rs     MSVC link.exe / lld-link、ld.lld / rust-lld、macOS cc
    ▼
 原生執行檔          artifact.rs：結構驗證、SHA-256 紀錄、（需要時）執行
```

沒有直譯器、Bytecode VM 或 JIT；不會轉譯成 C、Python 或 Rust。程式一定先完成編譯與連結，才會被執行。

## 模組

| 模組 | 職責 |
| --- | --- |
| `diagnostic.rs` | `Span`、錯誤與警告（`Severity`）、原始碼片段呈現 |
| `lexer.rs` | Token：指令 `--init/--run/--main/--end`、`using`、`return`、`->`、`{ }` … |
| `ast.rs` | `Program`、`FunctionDecl`、`Param`、`RunDirective`、`EntryItem`、`Stmt`、`Expr` |
| `parser.rs` | 頂層項目（`--init`、函數、`--run`、`--main`）、區塊、陳述句、運算式 |
| `typeck.rs` | 函式庫載入、名稱解析、作用域、參數與回傳型別檢查 |
| `stdlib.rs` | 標準函式庫的函式簽章（`io`、`string`、`shell`） |
| `ir.rs` | IR 定義、降轉、可到達性分析、文字輸出（`--emit ir`） |
| `codegen/mod.rs` | Cranelift 設定（最佳化等級、PIC）、函數宣告與定義、`runx_main` |
| `codegen/runtime.rs` | 各平台執行期：輸出、結束、整數輸出、Shell、進入點、Linux 系統呼叫機器碼 |
| `linker.rs` | 尋找並呼叫連結器 |
| `artifact.rs` | PE / ELF / Mach-O 結構驗證、SHA-256、執行產物（含防毒掃描的有限重試） |
| `project.rs` | `runx.toml` 解析與驗證（serde + toml）、專案範本 |
| `main.rs` | CLI：單檔模式、`new`、`init`、`build`、`run`、`clean`、`check` |

## AST 與 IR 的擴充（v0.0.2）

| 概念 | AST | Typed AST | IR |
| --- | --- | --- | --- |
| 函數宣告 | `FunctionDecl` | `TFunction` | `IrFunction` |
| 函數參數 | `Param` | 參數 = 前 n 個 `Local` | 前 n 個 local，由 Cranelift 區塊參數初始化 |
| 函數呼叫 | `ExprKind::FnCall` | `TExprKind::FnCall` | `Inst::Call` |
| return | `Stmt::Return` | `TStmt::Return` | `Inst::Ret` |
| 函數作用域 | — | `Checker::enter/leave` | 每個 `IrFunction` 有自己的 locals / vregs |
| Run Block | `EntryItem::Main` + `Program::body` | 進入點 `body` | 進入點 `body` |
| Run Function | `EntryItem::Run`（`Var` / `FnCall`） | `TStmt::Expr(FnCall)` | `Inst::Call` |
| Run Shell | `EntryItem::Run`（`shell(…)`） | `TStmt::RunShell` | `Inst::Shell` + `Inst::ExitOnFailure` |
| Program Entry | `Program::entry`（原始碼順序） | `TypedProgram::body` | `IrModule::body` → `runx_main` |

## 原生函數與 ABI

- 每個 runX 函數都是一個 Cranelift 函數，符號名稱 `__runx_fn<序號>_<名稱>`（Local linkage），避免與系統或執行期符號衝突。
- 使用 Cranelift 依 target triple 選擇的平台預設呼叫慣例：Windows x64 為 Microsoft x64（含 32 位元組 shadow space）、Linux / macOS x86_64 為 System V、ARM64 為 AAPCS64 系列。暫存器配置、callee-saved 暫存器保存、堆疊對齊與堆疊參數（超過暫存器數量時）都由 Cranelift 依該呼叫慣例處理。
- 實際執行驗證：x86_64 Windows、x86_64 Linux、ARM64 Linux（qemu）。`abi.rux` 與 `many_parameters_follow_the_abi` 以 11 個參數（含 string）驗證堆疊傳參與多值回傳。ARM64 Windows 與 macOS 的呼叫慣例**尚未實際執行驗證**。
- `int` 對應一個 `i64`；`string` 攤平成兩個 `i64`（指標、長度），回傳 `string` 時回傳兩個值。
- Linux 的 `_start` 是手寫機器碼：保存初始堆疊指標、對齊到 16 位元組（x86_64），再呼叫 `runx_main`。

## 執行期與體積

產生的程式不連結 C 執行期。`codegen::Uses` 掃描 IR，只產生實際用到的部分：

| 功能 | 何時產生 |
| --- | --- |
| `__runx_write_all` | 有任何輸出、除法（錯誤訊息）或 Shell |
| `__runx_print_i64` | 有輸出整數 |
| 除以 0 檢查與訊息 | 有除法 |
| `__runx_shell`（Windows：`CreateProcessW` 等；Linux：通用 syscall 機器碼） | 有使用 `shell` |
| Windows 主控台 UTF-8 切換 | 有輸出或 Shell |
| 自訂函數 | 從進入點可以呼叫到 |

所有字串常數結尾都有 NUL（長度不含 NUL）。v0.0.2 的字串只能來自字面值，因此任何字串值都以 NUL 結尾，Linux 的 `execve` 直接使用它。日後加入字串運算時必須維持這個不變式，或改為複製。

### 各平台依賴

| 平台 | 依賴 | 原因 |
| --- | --- | --- |
| Windows | `kernel32.dll`（`GetStdHandle`、`WriteFile`、`ExitProcess`、主控台字碼頁；Shell 另需 `CreateProcessW`、`WaitForSingleObject`、`GetExitCodeProcess`、`CloseHandle`、`GetSystemDirectoryW`、`MultiByteToWideChar`、`GetProcessHeap`、`HeapAlloc`、`HeapFree`） | Windows 沒有穩定的系統呼叫介面，kernel32 是最底層的公開 API |
| Linux | 無（靜態連結、直接系統呼叫） | Linux 系統呼叫介面穩定 |
| macOS | `libSystem`（`write`、`exit`、`posix_spawn`、`waitpid`） | macOS 不保證系統呼叫介面穩定，Apple 要求透過 libSystem |

## 最佳化等級

`runx.toml` 的 `build.optimization` 或 CLI 的 `-O` 直接對應 Cranelift 的 `opt_level`：

| 等級 | Cranelift | 說明 |
| --- | --- | --- |
| 0 | `none` | 幾乎不最佳化 |
| 1 | `speed` | 單檔模式預設（與 v0.0.1 相同） |
| 2 | `speed_and_size` | 專案模式預設 |

## 專案模式與產物管理

`runxc build` / `run`：

1. 由目前目錄往上尋找 `runx.toml`，以其所在目錄為基準解析所有相對路徑。
2. 編譯；**失敗時立即結束，絕不執行舊的產物**。
3. 連結後驗證 PE / ELF / Mach-O 結構與 CPU 架構，寫入 `<產物>.sha256`。
4. 需要執行時（`run`，或 `build` 且 `auto_run = true` 且沒有 `--no-run`）：目標必須等於目前平台；執行前再次比對 SHA-256 與結構。
5. 被執行程式的結束碼原封不動傳回。

`runxc clean` 只刪除有 runxc 建置紀錄、SHA-256 相符、位於專案目錄內的產物與其紀錄檔，以及因此變空的輸出目錄。

## 防毒軟體（Trend Micro PC-cillin）相容性

| 情況 | runxc 的處理 |
| --- | --- |
| 新檔案掃描中，暫時拒絕存取（Windows 錯誤 5 / 32） | 最多重試 30 次、每次間隔 0.5 秒 |
| 產物在建置後消失 | 明確回報「可能已被隔離」 |
| 產物內容被修改或清空（例如 PE 檔頭被清成 0） | SHA-256 不符或結構驗證失敗時明確回報，不會執行 |
| 重試後仍無法啟動 | 回報為防毒軟體造成的存取錯誤，並與編譯錯誤區分 |

runxc 不會關閉防毒軟體、不會修改排除清單，也不使用加殼或混淆等方式規避偵測。
