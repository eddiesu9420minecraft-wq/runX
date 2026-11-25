# runX Language Support

runX 語言（`.rux`）的 VS Code 擴充套件，對應 runX **v0.0.2**。

## 功能

- 語法高亮：`--init using`、`--run`、`--main` … `--end`、自訂函數、參數、`return`、`->` 回傳型別、`shell(…)`
- 自訂函數的**自動補全**、**Hover**（顯示簽章）、**跳轉至定義**（F12）、**大綱與符號列表**
- **編譯錯誤診斷**：呼叫 `runxc check --message-format json`，只檢查、不建置也不執行
- **runx.toml**：專案識別、設定鍵與 `build.target` 的補全、設定說明、設定錯誤提示
- 自動縮排、括號配對、程式碼片段（`--main`、`--run`、`func`、`funcr` …）

## 建置與執行

編輯器右上角：

| 按鈕 | 動作 |
| --- | --- |
| Build | 有 runx.toml 時執行 `runxc build`（依 `auto_run` 決定是否執行）；單檔時只編譯 |
| Build Only | `runxc build --no-run`；單檔時只編譯 |
| Run | `runxc run`；單檔時編譯成功後執行產生的原生程式 |
| Select Target | 選擇目標架構（狀態列也會顯示） |

**F5**：建置並執行。這只是方便的快捷鍵，**目前沒有原生斷點除錯功能**。

所有建置與執行都交給 `runxc` 完成；擴充套件本身不含任何 runX 直譯器。

## 安全性

- 遵守 VS Code **Workspace Trust**：在未受信任的工作區中，不會建置、不會執行原生程式或 Shell 指令，也不會採用工作區設定中的 `runx.compilerPath`。
- `shell("…")` 會在產生的程式**執行時**把指令交給系統 Shell，請勿把不受信任的文字放進指令中。

## 設定

| 設定 | 預設 | 說明 |
| --- | --- | --- |
| `runx.compilerPath` | `runxc` | runxc 的路徑 |
| `runx.diagnostics.onType` | `true` | 輸入時即時檢查 |
