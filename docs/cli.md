# runxc 命令列文件

runxc 是 runX 的 AOT 原生編譯器。這份文件與 `runxc --help` 的內容一致（v0.1.0-alpha）。English: [cli.en.md](cli.en.md)。

## 命令

| 命令 | 說明 |
| --- | --- |
| `runxc <檔案.rux> [選項]` | 編譯單一檔案；**不會執行**程式 |
| `runxc new <名稱>` | 建立新專案資料夾（`main.rux` + `runx.toml`） |
| `runxc init` | 在目前資料夾建立專案；不會覆寫既有的 `main.rux` 或 `runx.toml` |
| `runxc build [--no-run]` | 依 `runx.toml` 建置；`build.auto_run = true` 時建置成功後會執行程式 |
| `runxc run` | 建置並執行（不論 `auto_run`），結束碼為程式的結束碼 |
| `runxc clean` | 只刪除有 runxc SHA-256 紀錄且內容相符的建置產物 |
| `runxc check [檔案.rux] [--message-format json]` | 只檢查錯誤，不產生程式碼 |
| `runxc fmt [檔案.rux…] [--check] [--stdin]` | 格式化原始碼（只改空白與縮排；預設為整個專案）（開發中） |
| `runxc test [篩選] [--profile debug\|release]` | 建置並執行 `tests/**/*.rux`；預期輸出寫在 `.out`、預期結束碼寫在 `.code`（開發中） |
| `runxc doctor` | 檢查連結器、除錯器與專案設定（開發中） |
| `runxc lsp [--stdio]` | Language Server（給編輯器，見 `docs/editor-integration.md`）（開發中） |
| `runxc dap` | Debug Adapter（給編輯器，見 `docs/debugging.md`）（開發中） |

## 選項

| 選項 | 說明 |
| --- | --- |
| `-o, --output <路徑>` | 輸出路徑（單檔模式；預設與原始檔同一個資料夾） |
| `--target <目標>` | 編譯目標，預設為目前的主機；專案模式下覆寫 `build.target` |
| `--emit exe\|obj\|ir` | 輸出種類：執行檔（預設）、目的檔、runX IR（單檔模式） |
| `--linker <程式>` | 指定連結器（`link.exe`、`lld-link`、`ld.lld`、`rust-lld`、`cc` …） |
| `-O <0\|1\|2>` | 最佳化等級：Cranelift `none` / `speed` / `speed_and_size`（單檔模式預設 1） |
| `--no-run` | `build`：只編譯，即使 `auto_run = true` |
| `--profile debug\|release`、`--release` | `build` / `run` / `test`：debug 為 opt-level 0＋PDB / DWARF，輸出到 `build/debug/`；release 為 `runx.toml` 的設定（預設）（開發中） |
| `-g` | 單檔模式：產生除錯資訊（開發中） |
| `--message-format json` | `check` / `build` / `test` / `fmt` / `doctor`：在 stdout 輸出 JSON（開發中） |
| `--verbose` | 顯示每個編譯階段 |
| `--quiet` | 隱藏編譯器日誌（錯誤與程式輸出保留） |
| `--debug` | 顯示詳細的除錯資訊 |
| `--no-color` | 關閉 ANSI 色彩（也支援 `NO_COLOR` 環境變數） |
| `-h, --help` / `-V, --version` | 說明 / 版本 |

## 編譯目標

`x86_64-windows`、`aarch64-windows`、`x86_64-linux`、`aarch64-linux`、`x86_64-macos`、`aarch64-macos`

| 目標 | 需要的連結器 |
| --- | --- |
| Windows | MSVC `link.exe`（Visual Studio Build Tools「使用 C++ 的桌面開發」＋ Windows SDK），或 `--linker lld-link` |
| Linux | `ld.lld`，或 Rust 工具鏈內附的 `rust-lld`（自動尋找） |
| macOS | macOS 上的 `cc`（需要 macOS SDK） |

找不到連結器時，可以用 `--emit obj` 只產生目的檔。

## 結束碼

| 結束碼 | 意義 |
| --- | --- |
| `0` | 成功（或執行的程式回傳 0） |
| 程式的結束碼 | `runxc run` 與 `auto_run` 執行程式時 |
| `1` | 編譯、連結或設定檔錯誤 |
| `2` | 命令列參數錯誤 |

建置失敗時，**絕不會**執行舊的執行檔；為其他平台產生的執行檔也不會在本機執行。

## 環境變數

| 變數 | 說明 |
| --- | --- |
| `NO_COLOR` | 設定（非空、非 `0`）時關閉色彩 |
| `FORCE_COLOR` | `1` 時強制使用色彩（例如在 CI） |
| `TERM=dumb` | 關閉色彩 |

## 範例

```powershell
runxc main.rux -o main.exe
runxc new HelloWorld
runxc build --no-run
runxc main.rux --target aarch64-linux --emit obj -o main.o
runxc check main.rux --message-format json
```

## 日誌格式

編譯器日誌輸出到 **stderr**，格式為 `[ HH:MM:SS ] 等級 訊息`；程式本身的輸出到 stdout，不加時間戳記。詳見 README 的「編譯器輸出與日誌」。
