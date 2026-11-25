# runX

runX 是一門從零打造的原創程式語言，原始碼副檔名為 `.rux`。
編譯器 **runxc** 以 Rust 撰寫，採用 **AOT（預先編譯）** 方式，透過 [Cranelift](https://cranelift.dev/) 直接產生 x86_64 與 ARM64 的原生機器碼，再連結成原生執行檔。

> 目前版本：**v0.0.1**（早期版本，語法除了 `--init` 與 `using` 之外都可能調整）

```rux
--init using string
--init using io

--run
    string message = "Hello, runX!"
    io.print(message)
--end
```

```powershell
runxc main.rux -o main.exe
.\main.exe
# Hello, runX!
```

---

## 目錄

- [安裝與建置](#安裝與建置)
- [使用方式](#使用方式)
- [語法（v0.0.1）](#語法v001)
- [標準函式庫](#標準函式庫)
- [編譯錯誤](#編譯錯誤)
- [編譯器架構](#編譯器架構)
- [後端評估：LLVM 與 Cranelift](#後端評估llvm-與-cranelift)
- [平台支援與驗證狀態](#平台支援與驗證狀態)
- [測試](#測試)
- [已知限制](#已知限制)
- [授權](#授權)

---

## 安裝與建置

需求：

| 工具 | 用途 |
| --- | --- |
| Rust 1.85 以上（含 Cargo） | 建置 runxc |
| Windows：Visual Studio Build Tools（C++ 工作負載）與 Windows SDK | 連結 Windows 執行檔（`link.exe`、`kernel32.lib`） |
| Linux 目標：`ld.lld`，或 Rust 工具鏈內附的 `rust-lld`（runxc 會自動尋找） | 連結 ELF 執行檔 |
| macOS 目標：macOS 上的 `cc` | 連結 Mach-O 執行檔 |

```powershell
cd D:\runX
cargo build --release
.\target\release\runxc.exe --version
```

## 使用方式

```text
runxc <輸入檔.rux> [選項]

選項：
    -o, --output <路徑>    輸出檔案路徑（預設：與輸入檔同名）
        --target <目標>    編譯目標（預設：目前平台）
        --emit <種類>      輸出種類：exe（預設）、obj（目的檔）、ir（runX IR）
        --linker <程式>    指定連結器（link.exe、lld-link、ld.lld、rust-lld、cc …）
    -h, --help             顯示此說明
    -V, --version          顯示版本
```

支援的目標：`x86_64-windows`、`aarch64-windows`、`x86_64-linux`、`aarch64-linux`、`x86_64-macos`、`aarch64-macos`
（也接受 `arm64-linux`、`aarch64-unknown-linux-gnu` 等寫法）。

範例：

```powershell
# 編譯成目前平台的執行檔
runxc examples\hello.rux -o hello.exe

# 交叉編譯成 ARM64 Linux 靜態執行檔（使用 rust-lld）
runxc examples\hello.rux --target aarch64-linux -o hello-arm64

# 只產生目的檔
runxc examples\hello.rux --target aarch64-macos --emit obj -o hello.o

# 查看與架構無關的 runX IR
runxc examples\arith.rux --emit ir
```

結束碼：`0` 成功、`1` 編譯或連結失敗、`2` 命令列參數錯誤。

## 語法（v0.0.1）

一個 runX 程式由兩部分組成：

1. **初始化指令** `--init using <函式庫>`：載入函式庫，每行一個，必須寫在 `--run` 之前。
2. **程式區塊** `--run` … `--end`：依序執行的陳述句，每行一句。

```rux
// 這是註解
--init using string
--init using io

--run
    int a = 7                 // 宣告整數變數
    int b = a * 2 + 1         // 四則運算，先乘除後加減
    a = (a + b) / 3           // 重新指定
    string s = "你好\n"       // 字串（需要 using string）
    io.write(s)               // 輸出，不換行
    io.print(a)               // 輸出並換行
    io.print(string.len(s))   // 字串長度（位元組）
--end
```

### 型別

| 型別 | 說明 |
| --- | --- |
| `int` | 64 位元有號整數。字面值範圍 0 ～ 9223372036854775807，可用 `_` 分隔（`1_000_000`）。 |
| `string` | 不可變的 UTF-8 字串。使用 `string` 型別前必須 `--init using string`。 |

### 陳述句

| 形式 | 說明 |
| --- | --- |
| `<型別> <名稱> = <運算式>` | 宣告變數（必須初始化，同名變數不可重複宣告） |
| `<名稱> = <運算式>` | 重新指定（型別必須相同） |
| `<函式庫>.<函式>(<參數>)` | 函式呼叫 |

### 運算式

- 整數字面值、字串字面值（跳脫字元：`\n` `\t` `\r` `\0` `\\` `\"`）、變數
- 一元負號 `-`
- 二元運算 `+` `-` `*` `/`（僅限 `int`），優先順序：`*` `/` 高於 `+` `-`，皆為左結合
- 括號 `( )`

### 整數語意

- `+` `-` `*` 溢位時採二補數**環繞**（wrapping）。
- `/` 向 0 截斷（`-7 / 2 == -3`）。
- 除以 0 會在執行期輸出 `runX runtime error: division by zero` 到標準錯誤，並以結束碼 `1` 結束。
- `int` 最小值 `/ -1` 依環繞語意得到最小值本身（不會當機）。

## 標準函式庫

| 函式庫 | 函式 | 說明 |
| --- | --- | --- |
| `io` | `io.print(x)` | 輸出 `int` 或 `string`，並換行 |
| `io` | `io.write(x)` | 輸出 `int` 或 `string`，不換行 |
| `string` | `string.len(s)` | 回傳字串的 UTF-8 位元組長度（`int`） |

標準函式庫不依賴 C 執行期，而是由編譯器直接產生原生機器碼（詳見[執行期設計](#執行期設計)）。

## 編譯錯誤

所有錯誤都帶有錯誤碼與「檔案:行:列」位置（行、列由 1 起算，列以字元計），並標示原始碼：

```text
error[E0207]: 未定義的變數 `mesage`
 --> main.rux:6:14
  |
6 |     io.print(mesage)
  |              ^^^^^^

runxc: 錯誤：編譯失敗：共 1 個錯誤
```

| 錯誤碼 | 階段 | 說明 |
| --- | --- | --- |
| E0001 | 詞法 | 無法識別的字元或無效的數字 |
| E0002 | 詞法 | 字串缺少結尾的 `"` |
| E0003 | 詞法 | 無效的跳脫字元 |
| E0004 | 詞法 | 整數字面值超出範圍 |
| E0005 | 詞法 | 未知的指令（例如 `--start`） |
| E0101 | 語法 | 遇到非預期的 Token |
| E0102 | 語法 | 缺少 `--run` |
| E0103 | 語法 | 缺少 `--end` |
| E0104 | 語法 | `--end` 之後還有程式碼 |
| E0105 | 語法 | `--init` 寫在 `--run` 之後 |
| E0201 | 型別 | 未知的函式庫 |
| E0202 | 型別 | 函式庫重複載入 |
| E0203 | 型別 | 函式庫尚未載入（缺少 `--init using …`） |
| E0204 | 型別 | 函式庫中沒有此函式 |
| E0205 | 型別 | 參數數量錯誤 |
| E0206 | 型別 | 型別不符 |
| E0207 | 型別 | 未定義的變數 |
| E0208 | 型別 | 變數重複宣告 |
| E0209 | 型別 | 未知的型別 |
| E0210 | 型別 | 沒有回傳值的運算式被當成值使用 |
| E0211 | 型別 | 運算子不能用於此型別（例如字串相加） |
| E0212 | 型別 | 沒有作用的運算式陳述 |

語法分析與型別檢查會盡量一次回報多個錯誤；詞法錯誤會在進入語法分析前先回報。

## 編譯器架構

```text
 .rux 原始碼
    │  lexer.rs     詞法分析（Token + 行列位置）
    ▼
 Token
    │  parser.rs    遞迴下降語法分析（含錯誤復原）
    ▼
 AST（ast.rs）
    │  typeck.rs    靜態型別檢查、函式庫載入檢查、名稱解析
    ▼
 Typed AST
    │  ir.rs        降轉為與架構無關的三位址 IR（虛擬暫存器 + 區域槽）
    ▼
 runX IR
    │  codegen.rs   降轉為 Cranelift IR → x86_64 / ARM64 機器碼
    ▼
 目的檔（COFF / ELF / Mach-O）
    │  linker.rs    呼叫系統連結器
    ▼
 原生執行檔
```

| 模組 | 職責 |
| --- | --- |
| `src/diagnostic.rs` | `Span`（行、列）與錯誤訊息呈現 |
| `src/lexer.rs` | 詞法分析 |
| `src/ast.rs` | 抽象語法樹 |
| `src/parser.rs` | 語法分析 |
| `src/types.rs` | 型別定義 |
| `src/stdlib.rs` | 標準函式庫的函式簽章 |
| `src/typeck.rs` | 型別檢查，產生 Typed AST |
| `src/ir.rs` | runX IR 定義、降轉、文字輸出（`--emit ir`） |
| `src/target.rs` | 編譯目標（架構 × 作業系統） |
| `src/codegen.rs` | Cranelift 後端與執行期 |
| `src/linker.rs` | 尋找並呼叫連結器 |
| `src/main.rs` | 命令列介面 |

runxc 沒有直譯器、沒有 Bytecode VM，也不會把 runX 轉譯成 C / Python / Rust 原始碼；每次編譯都會先產生原生目的檔並完成連結，之後才能執行。

### runX IR 範例

```text
$ runxc examples\hello.rux --emit ir
str.0 = "Hello, runX!"
local.0: str
fn main() {
  %0: str = const str.0
  store local.0, %0
  %1: str = load local.0
  write.str %1, nl
  ret 0
}
```

### 執行期設計

產生的程式**不依賴 C 執行期（libc / CRT）**，因此執行檔非常小（Hello World 在 Windows 約 3.5 KB、Linux 約 1.7 KB）：

| 平台 | 輸出方式 | 進入點 |
| --- | --- | --- |
| Windows | 直接呼叫 `kernel32.dll` 的 `GetStdHandle` / `WriteFile` / `ExitProcess`；啟動時將主控台切換為 UTF-8，結束時還原 | `runx_entry` |
| Linux | 內嵌手寫的 `write` / `exit_group` 系統呼叫與 `_start`（x86_64 與 ARM64 各一份），靜態連結 | `_start` |
| macOS | 呼叫 libSystem 的 `write` / `exit`（macOS 系統呼叫介面不穩定） | `main` |

整數轉十進位、字串輸出迴圈、除以 0 檢查等，都以 Cranelift IR 撰寫並編譯成目標架構的機器碼。

## 後端評估：LLVM 與 Cranelift

| 面向 | LLVM（inkwell / llvm-sys） | Cranelift |
| --- | --- | --- |
| 安裝 | 需要預先安裝對應版本的 LLVM 開發套件，Windows 上特別麻煩 | 純 Rust crate，`cargo build` 即可 |
| 建置時間 / 體積 | 大 | 小 |
| 產生程式碼品質 | 最佳化非常強 | 品質不錯，最佳化較少 |
| 目標架構 | 非常多 | x86_64、ARM64、RISC-V、s390x（足夠本專案） |
| 目的檔輸出 | 內建 | `cranelift-object`（COFF / ELF / Mach-O） |
| 交叉編譯 | 需要 LLVM 啟用對應目標 | 開啟 crate feature 即可 |

**結論：v0.0.1 採用 Cranelift。** 本專案需要的是「容易建置、容易交叉編譯、能直接產生 x86_64 與 ARM64 目的檔」，而不是極致的最佳化。Cranelift 讓任何裝有 Rust 的人都能直接建置 runxc。由於前端先降轉為自有的 runX IR，日後若需要更強的最佳化，可以再增加 LLVM 後端而不影響前端。

已知的 Cranelift 限制：`cranelift-object` 的 COFF 輸出不支援 ARM64 的 ADRP 頁面重定位，因此 `aarch64-windows` 目標的資料存取改用 64 位元絕對位址。

## 平台支援與驗證狀態

v0.0.1 在 Windows 11 x64 上實際驗證的結果（✅ = 已實際測試；⚠️ = 尚未測試）：

| 目標 | 產生目的檔 | 連結執行檔 | 實際執行 |
| --- | --- | --- | --- |
| `x86_64-windows` | ✅ | ✅ MSVC `link.exe` | ✅ 本機執行 |
| `aarch64-windows` | ✅ | ✅ `link.exe /MACHINE:ARM64` | ⚠️ 未測試（沒有 ARM64 Windows 裝置） |
| `x86_64-linux` | ✅ | ✅ `rust-lld`（靜態連結） | ✅ WSL Ubuntu 原生執行 |
| `aarch64-linux` | ✅ | ✅ `rust-lld`（靜態連結） | ✅ `qemu-aarch64` 模擬執行 |
| `x86_64-macos` | ✅ | ⚠️ 未測試（需要 macOS） | ⚠️ 未測試 |
| `aarch64-macos` | ✅ | ⚠️ 未測試（需要 macOS） | ⚠️ 未測試 |

「產生目的檔」的驗證方式：以 `object` crate 解析產物，確認檔案格式、CPU 架構與進入點符號正確（見 `tests/e2e.rs`）。
跨架構驗證可用 `scripts\verify-cross.ps1` 重現。

runxc 編譯器本身目前只在 Windows x64 上建置與測試過。

## 測試

```powershell
cargo test
```

- **單元測試**（`src/*.rs`）：詞法、語法、型別檢查、IR 降轉、目標解析、錯誤訊息呈現。
- **端到端測試**（`tests/e2e.rs`）：實際呼叫 `runxc` 編譯並執行原生程式、比對輸出；涵蓋 CLI（`--version`、`--help`、錯誤參數）、整數邊界與環繞、字串與跳脫字元、除以 0、編譯錯誤的行列位置、六個目標的目的檔格式，以及 Linux / Windows 兩種架構的連結產物。

> **防毒軟體注意事項**：部分防毒軟體（例如 Trend Micro）會在新執行檔產生後先掃描數秒，期間執行會得到「存取被拒」，甚至可能把剛產生的小型執行檔隔離或損毀。端到端測試會在遇到權限錯誤時自動重試；若仍失敗，請將專案的 `target` 目錄加入防毒軟體的排除清單。

## 已知限制

v0.0.1 刻意保持精簡，以下功能**尚未實作**：

- 控制流程（`if`、迴圈）、比較運算子、布林型別
- 使用者自訂函式
- 字串串接、字串格式化、讀取輸入
- 浮點數
- macOS 連結與執行尚未經過測試；Windows ARM64 執行檔尚未在實機上執行過

## 授權

[MIT License](LICENSE)
