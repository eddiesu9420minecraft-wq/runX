# runX

**runX — Write simply. Run natively.**

[English](README.en.md) · 繁體中文

runX 是一門從零打造的原創程式語言，原始碼副檔名為 `.rux`。
編譯器 **runxc** 以 Rust 撰寫，採用 **AOT（預先編譯）**：透過 [Cranelift](https://cranelift.dev/) 直接產生 x86_64 與 ARM64 的原生機器碼，連結成不依賴 C 執行期的極小原生執行檔。

[![CI](https://github.com/eddiesu9420minecraft-wq/runX/actions/workflows/ci.yml/badge.svg)](https://github.com/eddiesu9420minecraft-wq/runX/actions/workflows/ci.yml)

> 目前版本：**v0.1.0-alpha**（第一個公開 Alpha 版；語言功能與 v0.0.3 相同。除了 `--init` 與 `using` 之外，語法仍可能調整）

```rux
--init using io

int counter = 0

increment {
    counter += 1
}

factorial(int n) -> int {
    if n <= 1 {
        return 1
    }

    return n * factorial(n - 1)
}

--run increment

--main
    bool enabled = true

    if enabled {
        io.print("runX v0.0.3")
    }

    for i in 0..5 {
        io.print(i)
    }

    int x = 0

    while x < 3 {
        x += 1
    }

    io.print(x)
    io.print(counter)
    io.print(factorial(10))
--end
```

```text
runX v0.0.3
0
1
2
3
4
3
1
3628800
```

這段輸出是由 runxc 編譯出來的 4,096 bytes 原生執行檔（x86_64 Windows）實際印出的。

---

## 目錄

- [安裝與建置](#安裝與建置)
- [快速開始](#快速開始)
- [語法概覽](#語法概覽)
- [控制流程（v0.0.3）](#控制流程v003)
- [Shell 與安全性](#shell-與安全性)
- [runx.toml 專案設定](#runxtoml-專案設定)
- [CLI](#cli)
- [VS Code 擴充套件](#vs-code-擴充套件)
- [編譯器架構](#編譯器架構)
- [平台支援與驗證狀態](#平台支援與驗證狀態)
- [效能與執行檔體積](#效能與執行檔體積)
- [測試](#測試)
- [防毒軟體相容性](#防毒軟體相容性)
- [尚未完成的功能與限制](#尚未完成的功能與限制)
- [授權](#授權)

文件：[語法教學](docs/tutorial.md) · [CLI 文件](docs/cli.md) · [語言規格](docs/language-spec.md) · [UI Runtime 預留介面](docs/ui-runtime.md) · [安全性](SECURITY.md) · [編譯器架構](docs/architecture.md) · [效能報告](docs/benchmark-v0.0.3.md) · [變更紀錄](CHANGELOG.md) · [發布紀錄檢查](docs/release-integrity.md)

---

## 安裝與建置

### 下載（Windows x64）

- **Create Your World**：在「開發工具」分類安裝 runX，可以把 `runxc` 加入使用者 PATH，並自動更新。
- **GitHub Releases**：[下載](https://github.com/eddiesu9420minecraft-wq/runX/releases) `runxc-<版本>-x86_64-windows.zip`，以 `SHA256SUMS.txt` 與 `.sig` 簽章驗證（見 [SECURITY.md](SECURITY.md)）。

用 runxc 產生 Windows 執行檔時，仍需要 Visual Studio Build Tools（C++ 工作負載）與 Windows SDK 提供的連結器；沒有連結器時可以用 `--emit obj` 只產生目的檔。

### 從原始碼建置

| 工具 | 用途 |
| --- | --- |
| Rust 1.85 以上（含 Cargo） | 建置 runxc |
| Windows：Visual Studio Build Tools（C++ 工作負載）與 Windows SDK | 連結 Windows 執行檔（`link.exe`、`kernel32.lib`） |
| Linux 目標：`ld.lld`，或 Rust 工具鏈內附的 `rust-lld`（runxc 會自動尋找） | 連結 ELF 執行檔 |
| macOS 目標：macOS 上的 `cc` | 連結 Mach-O 執行檔 |

```powershell
git clone https://github.com/eddiesu9420minecraft-wq/runX.git
cd runX
cargo build --release
.\target\release\runxc.exe --version
```

## 快速開始

### 專案模式

```powershell
runxc new HelloWorld
cd HelloWorld
runxc run
```

`runxc new` 產生：

```text
HelloWorld/
├── main.rux
└── runx.toml
```

### 單檔模式（與 v0.0.1 相同，不會自動執行）

```powershell
runxc main.rux -o main.exe
.\main.exe
```

## 語法概覽

完整規格見 [docs/language-spec.md](docs/language-spec.md)。

### 程式結構

| 項目 | 說明 |
| --- | --- |
| `--init using <函式庫>` | 載入函式庫（`io`、`string`、`shell`），必須寫在最前面 |
| `--main` … `--end` | 主要程式區塊，每份程式最多一個，可以省略 |
| `--run <函數>` | 執行無參數函數（可省略括號） |
| `--run <函數>(<參數>)` | 執行帶參數的函數 |
| `--run shell("<指令>")` | 執行 Shell 指令 |
| 函數宣告 | `名稱(參數) -> 回傳型別 { … }`，不使用 `fn` 等關鍵字 |
| 全域變數 | 頂層的 `int counter = 0`（初始值須為編譯期常數） |

所有 `--run` 與 `--main` **依原始碼順序**執行，並整合在同一個原生進入點中。函數宣告本身不會執行；名為 `main` 的函數只是普通函數。單行 `--run` 不需要 `--end`。

> v0.0.1 的多行 `--run` … `--end` 區塊仍可使用，但已淘汰，編譯時會顯示警告 `W0001`，請改用 `--main` … `--end`。

### 函數

```rux
--init using io

multiply(int a, int b) -> int {
    return a * b
}

calculate(int x) -> int {
    return multiply(x, 2)      // 函數互相呼叫
}

main {                         // 無參數函數可以省略括號
    io.print(calculate(100))   // 呼叫時必須加括號
    io.print(square(12))       // 前向引用
}

square(int n) -> int {
    int result = n * n         // 區域變數只存在於這個函數內
    return result
}

--run main
```

- 參數與回傳值支援 `int`、`bool`、`string`；沒有宣告回傳型別的函數為 void。
- 每個函數與 `--main` 都有獨立作用域，每個 `{ … }` 區塊再開一層；全域變數在所有地方都看得到。
- 編譯器檢查：參數數量與型別、回傳型別、**每條路徑都要 `return`**、重複函數、未定義函數、作用域洩漏。

### 型別、變數與運算

| 型別 | 說明 |
| --- | --- |
| `int` | 64 位元有號整數；`+ - * / %`，溢位環繞，`/` 向 0 截斷，`%` 的符號跟隨被除數，除以 0 為執行期錯誤（結束碼 1） |
| `bool` | `true` / `false`；`!`、`&&`、`\|\|`（短路求值） |
| `string` | 不可變的 UTF-8 字串（使用此型別需要 `--init using string`）；`==` / `!=` 比較內容 |

比較：`==`、`!=`（同型別）、`<`、`<=`、`>`、`>=`（`int`）。沒有隱含轉型：`if x` 不行，要寫 `if x != 0`。
指定：`x = 20`、`x += 5`、`x -= 2`、`x *= 3`、`x /= 2`、`x %= 5`。

### 標準函式庫

| 函式 | 說明 |
| --- | --- |
| `io.print(x)` | 輸出 `int`、`bool`（`true` / `false`）或 `string` 並換行 |
| `io.write(x)` | 輸出，不換行 |
| `string.len(s)` | UTF-8 位元組長度 |
| `shell(cmd)` | 執行 Shell 指令並回傳結束碼（需要 `--init using shell`） |

## 控制流程（v0.0.3）

```rux
if score >= 90 {
    io.print("A")
} else if score >= 60 {
    io.print("PASS")
} else {
    io.print("FAIL")
}

while i < 10 {           // 每次迭代都重新計算條件
    i += 1
}

for i in 0..10 { }       // 0 到 9（不含結尾）
for i in 1..=10 { }      // 1 到 10（含結尾）

for i in 0..100 {
    if i == 5 {
        continue         // 下一次迭代
    }
    if i == 10 {
        break            // 結束最內層迴圈
    }
    io.print(i)
}
```

| 功能 | 規則 |
| --- | --- |
| 條件 | 必須是 `bool`（E0222） |
| 區塊 | 每個區塊是獨立作用域，可以讀寫外層變數、可以 `return` |
| `for` 範圍 | 端點是 `int`，可以是變數或函數結果，**只在進入迴圈時求值一次**；迴圈變數唯讀；起點大於終點時不執行；`..=` 到 int 最大值也不會溢位；不建立陣列 |
| `break` / `continue` | 作用於最內層迴圈；迴圈外使用是 E0223 |
| 回傳路徑 | 非 void 函數的每條可到達路徑都必須 `return`（E0219） |
| 無法到達的程式碼 | 警告 W0002，且不會被編譯 |
| 全域變數 | `int` / `bool` / `string`；初始值只能是編譯期常數（E0226），編譯器絕不執行使用者函數或 Shell；存放在原生資料區，未讀取的全域變數會被移除 |
| 遞迴 | 原生呼叫；Windows 執行檔保留 8 MiB 堆疊（與 Linux 預設相同）；沒有 runX 自己的堆疊溢位檢查，溢位時由作業系統結束程式 |

`if`、`while`、`for` 直接編譯成 Cranelift 的基本區塊與條件分支，不是模擬執行。

## Shell 與安全性

`shell("…")` 只在**產生的原生程式執行時**才執行；runxc 在編譯期間絕不會執行 Shell 指令或任何使用者程式碼。

| 平台 | 實作 | 額外依賴 |
| --- | --- | --- |
| Windows | `CreateProcessW` 啟動 `<系統目錄>\cmd.exe /d /s /c "<指令>"`，指令轉為 UTF-16（支援 Unicode 指令與路徑） | 無（kernel32） |
| Linux | 系統呼叫 `clone` + `execve("/bin/sh", ["sh", "-c", 指令])` + `wait4` | 無（靜態連結） |
| macOS | libSystem 的 `posix_spawn` + `waitpid` | libSystem（macOS 不保證系統呼叫介面穩定）——**尚未實際測試** |

- 子程序繼承標準輸入、輸出與錯誤；程式會等待子程序結束。
- `shell(…)` 回傳結束碼；`--run shell(…)` 的結束碼非 0 時，整個程式以該結束碼結束（無法啟動 Shell 時為 127）。
- Linux / macOS 被訊號終止的子程序回傳 128 + 訊號編號。
- 不會提升權限。

> ⚠️ **Shell 注入風險**：指令會原封不動交給 `cmd.exe` 或 `/bin/sh`，`&`、`|`、`;`、`>`、`$()`、`%VAR%` 等都會生效。只執行你完全信任的指令，**不要把來自檔案、網路或使用者輸入的文字放進 `shell(…)`**。

## runx.toml 專案設定

```toml
[project]
name = "HelloWorld"
version = "0.0.1"
entry = "main.rux"

[build]
target = "native"
output = "build/HelloWorld.exe"
optimization = 2
auto_run = false
```

| 設定 | 預設 | 說明 |
| --- | --- | --- |
| `project.name` | （必填） | 專案名稱 |
| `project.version` | `"0.0.1"` | 專案版本 |
| `project.entry` | `"main.rux"` | 入口原始碼 |
| `build.target` | `"native"` | `native` 或 `x86_64-windows`、`aarch64-windows`、`x86_64-linux`、`aarch64-linux`、`x86_64-macos`、`aarch64-macos` |
| `build.output` | `"build/<name>"` | 編譯產物路徑 |
| `build.optimization` | `2` | `0` / `1` / `2` = Cranelift `none` / `speed` / `speed_and_size` |
| `build.auto_run` | `false` | `runxc build` 成功後是否執行產生的原生程式 |

- 所有相對路徑以 `runx.toml` 所在目錄為基準。
- 未知欄位、錯誤型別、不支援的目標或最佳化等級都會回報清楚的錯誤（含行列位置）。
- `auto_run` 只控制「是否執行整個編譯產物」，不影響 `--run` 的行為。新專案預設 `false`，避免意外執行程式。

## CLI

| 指令 | 說明 |
| --- | --- |
| `runxc <檔案.rux> [-o 輸出]` | 單檔編譯（不會自動執行） |
| `runxc new <名稱>` | 建立新專案 |
| `runxc init` | 在目前目錄建立專案（不覆蓋既有的 `main.rux` 或 `runx.toml`） |
| `runxc build` | 依 `runx.toml` 建置；`auto_run = true` 時執行 |
| `runxc build --no-run` | 只建置，不執行 |
| `runxc run` | 建置並執行（不論 `auto_run`），傳回程式的結束碼 |
| `runxc clean` | 只刪除有 runxc 建置紀錄且 SHA-256 相符的產物 |
| `runxc check [檔案.rux] [--message-format json]` | 只檢查錯誤 |

| 選項 | 說明 |
| --- | --- |
| `--target <目標>` | 編譯目標（專案模式會覆蓋 `build.target`） |
| `--emit exe\|obj\|ir` | 輸出種類（單檔模式） |
| `--linker <程式>` | 指定連結器 |
| `-O <0\|1\|2>` | 最佳化等級（單檔模式預設 1） |
| `--verbose` | 顯示所有編譯階段 |
| `--quiet` | 隱藏一般編譯日誌（保留錯誤與程式輸出） |
| `--debug` | 顯示詳細的編譯器除錯資訊 |
| `--no-color` | 停用 ANSI 顏色（也支援 `NO_COLOR` 環境變數） |
| `--version`、`--help` | 版本與說明 |

- 編譯失敗時**絕不執行**舊的產物。
- 目標與目前平台不同時，產物不會被執行，並顯示提示。
- 結束碼：成功或被執行程式的結束碼；`1` 編譯／連結／設定錯誤；`2` 命令列參數錯誤。

### 輸出語言與日誌

runxc 的所有訊息（CLI、錯誤、警告、日誌）一律為英文。編譯器日誌與診斷訊息只寫到 **stderr**，格式為 `[ HH:MM:SS ] LEVEL Message`（本機時間、24 小時制）；程式本身的 `io.print`、`io.write` 與 Shell 輸出原樣寫到 stdout，不會加上時間戳，也不會影響中文輸出。

```text
[ 15:45:04 ] BUILD Compiling Demo v0.0.1 (main.rux) for x86_64-windows (x86_64, Windows), opt-level 2 (speed_and_size)
[ 15:45:04 ] LINK  Linked with link.exe in 37.3 ms
[ 15:45:04 ] OK    Built build\Demo.exe: 3,072 bytes (3.00 KiB), 47.0 ms total (compile 7.4 ms, link 37.3 ms)
[ 15:45:04 ] RUN   Running build\Demo.exe
你好，世界
[ 15:45:04 ] EXIT  Process exited with code 0 in 9.4 ms
```

| 等級 | 顏色 | 用途 |
| --- | --- | --- |
| `INFO` | 藍 | 一般資訊 |
| `BUILD` | 藍 | 編譯階段 |
| `LINK` | 紫 | 連結階段 |
| `OK` | 綠 | 成功 |
| `WARN` | 黃 | 警告 |
| `ERROR` | 紅 | 錯誤 |
| `RUN` | 青 | 啟動原生程式 |
| `EXIT` | 綠／紅 | 程式結束（結束碼 0 為綠色） |
| `DEBUG` | 灰 | 除錯資訊（`--debug`） |

時間、檔案大小、編譯與連結耗時、結束碼與執行耗時都是實際量測值。stderr 不是終端機（例如導向檔案或 CI）時自動停用顏色；`FORCE_COLOR=1` 可強制啟用。Windows 主控台會啟用 ANSI 虛擬終端處理，無法啟用時自動改為無色輸出。

編譯錯誤採用 Rust 編譯器的格式：

```text
error[E0207]: cannot find variable `mesage` in this scope
 --> main.rux:3:14
  |
3 |     io.print(mesage)
  |              ^^^^^^

[ 15:43:59 ] ERROR Could not compile `main.rux` due to 1 previous error
```

## VS Code 擴充套件

位於 [`editors/vscode`](editors/vscode)，打包為 `dist/runx-language-support-0.0.3.vsix`：

```powershell
code --install-extension dist\runx-language-support-0.0.3.vsix
```

- `.rux` 語法高亮：指令、函數、參數、`return`、`->`、`shell`，以及 v0.0.3 的 `bool`、`true` / `false`、`if` / `else`、`while`、`for` / `in`、`break` / `continue`、比較、邏輯、範圍（`..` / `..=`）、`%` 與複合指定運算子
- 依編譯器的作用域規則辨識全域變數、參數、區塊區域變數與唯讀迴圈變數（語意標記：全域變數帶 `static`、迴圈變數帶 `readonly`）
- 自動補全（函數、關鍵字、函式庫成員、游標處可見的變數）、Hover（函數簽章與變數種類）、跳轉至定義（函數與變數）、大綱與符號列表（含全域變數）
- 透過 `runxc check` 的編譯錯誤診斷（含 `help:` 建議）；`runx.toml` 專案識別、設定補全與說明
- 自動縮排、括號配對、程式碼片段（`if`、`ifelse`、`ifelif`、`while`、`for`、`fori`、`func`、`funcr`、`funcrec`、`global` …）
- 右上角按鈕：**Build**、**Build Only**、**Run**、**Select Target**；**F5** 建置並執行（**不含**原生斷點除錯）
- 遵守 Workspace Trust：未受信任的工作區不建置、不執行原生程式或 Shell 指令

所有建置與執行都交給 runxc；擴充套件中沒有 runX 直譯器，變數分析只用來提供編輯器功能，錯誤一律由真正的編譯器回報。專案中沒有官方 Logo 的原始圖檔，因此擴充套件目前沒有圖示（依指示不自行設計）。

## 編譯器架構

```text
runX 原始碼 → Lexer → Parser → AST → 語意分析／型別檢查 → runX IR → Cranelift → 目的檔 → 連結器 → 原生執行檔
```

詳見 [docs/architecture.md](docs/architecture.md)。重點：

- 每個 runX 函數都編譯成真正的原生函數，使用平台的呼叫慣例。
- 所有執行指令整合在 `runx_main`，各平台只有一個作業系統進入點。
- 未使用的函數與執行期（例如沒用到 `shell` 時的 Shell 執行期）不會被產生。
- 控制流程以結構化 IR 表示，再轉成 Cranelift 的基本區塊與條件分支；常數摺疊、常數條件消除、無法到達程式碼與未使用全域變數的移除都保留語意（函數副作用、Shell 呼叫與短路求值）。
- 後端選擇 Cranelift（純 Rust、免安裝、交叉編譯容易）；前端透過自有 IR 與後端解耦，日後可加入 LLVM 後端。

## 平台支援與驗證狀態

v0.0.3 在 Windows 11 x64 上實際驗證（`scripts\verify-cross.ps1`：**178 PASS / 0 FAIL / 69 未驗證**，15 個測試程式 × 6 個目標）：

| 目標 | 目的檔 | 連結 | 實際執行 |
| --- | --- | --- | --- |
| `x86_64-windows` | ✅ | ✅ MSVC `link.exe` | ✅ 本機 |
| `aarch64-windows` | ✅ | ✅ `link.exe /MACHINE:ARM64` | ⚠️ **未驗證**（沒有 ARM64 Windows 裝置） |
| `x86_64-linux` | ✅ | ✅ `rust-lld`（靜態） | ✅ WSL Ubuntu 原生執行 |
| `aarch64-linux` | ✅ | ✅ `rust-lld`（靜態） | ✅ `qemu-aarch64` 模擬執行 |
| `x86_64-macos` | ✅ | ⚠️ **未驗證**（需要 macOS） | ⚠️ **未驗證** |
| `aarch64-macos` | ✅ | ⚠️ **未驗證**（需要 macOS） | ⚠️ **未驗證** |

v0.0.3 新增的跨架構程式：驗收程式、遞迴（階乘、費波那契、最大公因數、互相遞迴、深度 20 000、9 個參數的遞迴）、控制流程（`if` 鏈、短路求值副作用、`break` / `continue`、巢狀迴圈、字串比較）、i64 邊界與 `%` 除以 0。

目的檔產生成功**不等於**完整的平台支援；macOS 與 ARM64 Windows 在實機執行前都視為未驗證。runxc 本身目前只在 Windows x64 上建置與測試過。

## 效能與執行檔體積

以 `scripts\benchmark.ps1` 在本機（AMD Ryzen 7 7445HS，Windows 11 x64 + WSL 2 Ubuntu）實際量測；runX 一律 `-O 2`，與 `dist/` 中發布的 v0.0.2 runxc 及等效的 Rust 程式比較。完整報告：[docs/benchmark-v0.0.3.md](docs/benchmark-v0.0.3.md)。

### 執行檔大小（bytes，x86_64-windows）

| 程式 | runX v0.0.2 | **runX v0.0.3** | Rust `rustc -O` | Rust 體積最佳化¹ |
| --- | ---: | ---: | ---: | ---: |
| Hello World | 3,072 | **3,072** | 130,560 | 108,544 |
| v0.0.2 驗收程式 | 5,120 | **5,120** | — | — |
| v0.0.3 驗收程式 | — | **4,096** | — | — |
| 階乘（遞迴） | — | **3,072** | 131,072 | 110,080 |
| 迴圈（`for` + `while` + `break` / `continue`） | — | **3,584** | 131,584 | 110,080 |

¹ `-C opt-level=z -C panic=abort -C codegen-units=1 -C lto=fat -C strip=symbols`

各目標（v0.0.3）：Hello World 3,072 / 3,072 / 1,400 / 1,400；v0.0.3 驗收程式 4,096 / 3,584 / 2,120 / 2,072（x86_64-windows / aarch64-windows / x86_64-linux / aarch64-linux）。v0.0.2 的程式在 v0.0.3 編譯後大小完全不變。

### 編譯時間（Windows x86_64，20 次平均）

| 動作 | v0.0.2 | v0.0.3 |
| --- | ---: | ---: |
| hello.rux → 目的檔 | 15.3 ms | 15.6 ms |
| hello.rux → 執行檔（含 `link.exe`） | 54.5 ms | 54.4 ms |
| v0.0.3 驗收程式 → 目的檔 | — | 17.0 ms |
| v0.0.3 驗收程式 → 執行檔 | — | 55.4 ms |
| 參考：`rustc -O` 同等的階乘程式 | — | 164 ms |

大部分時間是 `link.exe`；控制流程沒有讓編譯變慢（差異在量測誤差內）。

### 啟動時間與記憶體

| 程式 | Windows 啟動到結束（100 次平均） | Windows 峰值工作集 | Linux 啟動到結束（WSL） | Linux 最大常駐記憶體 |
| --- | ---: | ---: | ---: | ---: |
| Hello World v0.0.2 | 8.74 ms | 4,840 KB | 0.632 ms | 392 KB |
| Hello World v0.0.3 | 8.70 ms | 4,848 KB | 0.621 ms | 392 KB |
| Rust Hello World | 9.45 ms | 5,424 KB | — | — |
| `/bin/true`（參考） | — | — | 0.969 ms | 1,600 KB |

Windows 的時間主要是建立程序本身的成本；峰值工作集大多是作業系統載入器與 DLL 的頁面。

### CPU 運算（Windows x86_64，7 次的中位數）

| 程式 | 結果（runX 與 Rust 相同） | runX v0.0.3 | Rust `-O` | runX / Rust |
| --- | --- | ---: | ---: | ---: |
| 質數計數（試除法，100 萬以下） | 78,498 | 118.4 ms | 99.2 ms | 1.19× |
| `fib(35)`（約 3 千萬次遞迴呼叫） | 9,227,465 | 60.9 ms | 27.2 ms | 2.24× |

Rust 版本以 `std::hint::black_box` 讀取輸入並印出結果，避免 LLVM 在編譯期算完；兩者的輸出都經過比對。Linux x86_64（WSL）上的 runX：質數 110.7–114.3 ms、`fib(35)` 55.3–56.9 ms。`fib` 的差距主要來自 LLVM 對遞迴的內聯與展開，Cranelift 不做這類最佳化。迴圈與階乘程式的執行時間（約 8 ms）幾乎都是程序啟動成本，因此不列為 CPU 效能數據。

## 測試

```powershell
cargo test                           # 182 個 Rust 測試
cd editors\vscode; npm install; npm test   # 21 個擴充套件測試
.\scripts\verify-cross.ps1 -Qemu ~/runx-tools/qemu/ex/usr/bin/qemu-aarch64
.\scripts\benchmark.ps1
```

| 測試 | 數量 | 內容 |
| --- | ---: | --- |
| 單元測試（`src/`） | 77 | 詞法、語法、型別檢查、IR、目標、`runx.toml`、產物驗證、日誌格式；v0.0.3：運算子優先順序、控制流程語法、型別與作用域、回傳路徑、全域變數、編譯期求值、常數摺疊、短路求值的 IR |
| v0.0.1 端到端（`tests/e2e.rs`） | 23 | v0.0.1 的全部 47 個測試都保留並通過 |
| 日誌（`tests/e2e_logging.rs`） | 11 | 日誌格式與時間、等級、旗標、顏色、實際檔案大小、結束碼 |
| v0.0.2 端到端（`tests/e2e_v002.rs`） | 40 | 函數、作用域、ABI、`--run`、舊語法、Shell、`runx.toml`、`auto_run` … |
| v0.0.3 端到端（`tests/e2e_v003.rs`） | 31 | bool、比較、邏輯、短路求值副作用、重新指定、`%`、i64 邊界、if / 巢狀 if、while、for、空範圍、break / continue、巢狀迴圈、區塊作用域、遞迴與互相遞迴、堆疊溢位行為、8 MiB 堆疊、全域變數、錯誤診斷與 JSON、無法到達警告、既有語法相容、跨架構產物、含空格路徑的專案 |
| 跨架構（`tests/cross/`） | 15 個程式 | 6 個目標的目的檔與連結；Windows / Linux x86_64 / Linux ARM64 實際執行並比對輸出與結束碼 |
| VS Code 擴充套件（`editors/vscode/test/`） | 21 | 符號與作用域分析、語意標記、命令註冊、Workspace Trust、補全、Hover、跳轉、TextMate 語法（`vscode-textmate`） |

v0.0.2 的 129 個 Rust 測試與 12 個擴充套件測試全部保留。只有 4 個測試的預期值調整，測試目的不變：`version_flag` 改為讀取 Cargo 的版本號（不再寫死 0.0.2）；其餘 3 個因 v0.0.3 的常數摺疊與新的 `>` 運算子而調整（`emit_ir` 與 `ir::arithmetic_ir_and_display`：常數 `1 + 2` 現在會被摺疊，改用變數來檢查 `add` / `mul` 指令，`emit_ir` 另外檢查摺疊結果 `const 3`；`lexer::v002_tokens`：`- >` 現在是 `-` 與 `>`）。擴充套件的測試使用模擬的 VS Code API 與官方 TextMate 引擎；編輯器中的互動操作**尚未手動驗證**。

## 防毒軟體相容性

部分防毒軟體（例如 Trend Micro PC-cillin）會在新執行檔產生後掃描數秒，期間拒絕存取，甚至可能隔離或清空剛產生的小型執行檔。runxc 的處理方式：

- 連結後記錄 SHA-256（`<產物>.sha256`），執行前再次比對；同時驗證 PE / ELF / Mach-O 的基本結構與 CPU 架構。
- 對暫時性的存取拒絕最多重試 30 次（約 15 秒）。
- 遇到存取拒絕時會先顯示 `WARN` 日誌，然後重試。
- 產物消失、被修改或損毀時，會明確說明這可能是防毒軟體造成，並非編譯錯誤（英文訊息：`this is usually caused by antivirus software …, not by a compile error`）。
- 不會關閉防毒軟體、不會修改排除清單，也不以加殼、混淆等方式規避偵測。若持續受影響，請自行在防毒軟體中確認或排除建置輸出目錄。

## 尚未完成的功能與限制

- 沒有字串串接、格式化、讀取輸入、浮點數、陣列。
- 字串只支援 `==` / `!=`，沒有大小比較。
- 全域變數的初始值只能是編譯期常數。
- 沒有 runX 自己的堆疊溢位檢查：過深的遞迴由作業系統的保護頁結束程式（Windows `0xC00000FD`、Linux SIGSEGV），沒有 runX 的錯誤訊息。
- 整數字面值不能直接寫 int 最小值（請寫 `-9223372036854775807 - 1`）。
- Linux / macOS 的 Shell 結束碼只有 8 位元（0–255）。
- 字串中的 `\0` 會截斷 Shell 指令。
- macOS：只驗證到目的檔，連結與執行（含 Shell）尚未測試；ARM64 Windows：已連結但尚未在實機執行。
- runxc 本身只在 Windows x64 上建置與測試過；WSL 中沒有 Rust 工具鏈，Linux 是以交叉編譯的產物驗證。
- VS Code 擴充套件尚未在編輯器中手動驗證互動；沒有原生除錯功能；沒有官方 Logo 圖示。
- Windows 上有輸出的程式會在執行期間把主控台字碼頁切換為 UTF-8，結束時還原。
- 彩色日誌已透過強制顏色（`FORCE_COLOR`）與導向輸出測試，尚未在每一種終端機以肉眼確認。
- 本機的 `v0.0.2` Tag 與發布的 v0.0.2 套件不一致（見 [docs/release-integrity.md](docs/release-integrity.md)），沒有改寫既有 Tag。

## 授權

[MIT License](LICENSE)
