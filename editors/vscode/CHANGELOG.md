# 變更紀錄

## 0.0.2 — 2026-11-25

首個版本，對應 runX v0.0.2。

- `.rux` 語法高亮：`--init`、`--run`、`--main`、`--end`、自訂函數宣告與參數、`return`、`->`、`shell`
- 自訂函數的自動補全、Hover、跳轉至定義、大綱與符號列表
- 透過 `runxc check --message-format json` 顯示編譯錯誤與警告
- `runx.toml` 專案識別、設定補全與說明，並顯示設定錯誤
- 編輯器右上角按鈕：Build、Build Only、Run、Select Target；F5 建置並執行
- 遵守 Workspace Trust：未受信任的工作區不建置、不執行
- 自動縮排、括號配對、程式碼片段
