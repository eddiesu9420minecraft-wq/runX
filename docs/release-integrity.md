# 發布紀錄與 Git Tag 一致性

檢查日期：2026-11-25（v0.0.3 發布前）。所有結果都是實際比對得到的；既有的 Tag 沒有被改寫。

## v0.0.2

| 項目 | 值 |
| --- | --- |
| Tag `v0.0.2` | 附註 Tag 物件 `0119e22`，指向提交 `0ed0bba`（runX v0.0.2：functions, --main/--run, shell, runx.toml, VS Code extension） |
| 之後的修正提交 | `48e1a29`（v0.0.2 fix: English CLI and unified compiler logger） |
| `dist/runx-v0.0.2-src.zip` | 解壓縮後與 `git archive 48e1a29` **逐檔完全相同** |
| `dist/runx-v0.0.2-src.zip` 與 Tag | 不同：`git diff --stat v0.0.2 48e1a29` 為 33 個檔案、+2414 / −519 行 |
| `dist/runx-v0.0.2-x86_64-windows.zip` | 內含的 `runxc.exe` 輸出英文介面（`runxc 0.0.2 (runX v0.0.2, backend: Cranelift)`），並附 `README.en.md`，即 `48e1a29` 的建置 |
| `dist/SHA256SUMS.txt` | 三個 v0.0.2 檔案的 SHA-256 全部相符 |

主要差異（Tag → 發布套件）：英文 CLI 與診斷訊息、`= help:` 建議、統一的日誌模組（`src/log.rs`）、`--verbose` / `--quiet` / `--debug` / `--no-color`、`README.en.md`、英文化的 VS Code 擴充套件、11 個日誌測試。

**結論**：發布的 v0.0.2 套件對應 `48e1a29`，不是 `v0.0.2` Tag 所指的 `0ed0bba`。若要讓 Tag 與套件一致，需要由維護者決定是否移動 Tag（`git tag -f -a v0.0.2 48e1a29`）；這會改寫既有 Tag，因此本次沒有執行。

## v0.0.1

| 項目 | 值 |
| --- | --- |
| Tag `v0.0.1` | 指向 `c20fd70` |
| `dist/archive/v0.0.1/SHA256SUMS.txt` | 兩個 v0.0.1 檔案的 SHA-256 全部相符 |

## v0.0.3

v0.0.3 的原始碼套件以 `git archive v0.0.3` 產生，Tag 建立在同一個提交上，因此兩者一致。

## 2026-11-28：開源前改寫提交作者

公開倉庫前，所有提交的作者與提交者改為 `pikara <260145869+eddiesu9420minecraft-wq@users.noreply.github.com>`（只改作者資訊，每個提交的檔案內容完全相同；改寫後最新提交的樹與原本相同）。因此提交編號改變，本文件上方提到的舊編號對照如下：

| 舊提交 | 新提交 | 標籤 |
| --- | --- | --- |
| `c20fd70` | `deaf74e` | `v0.0.1` |
| `0ed0bba` | `79bff33` | `v0.0.2` |
| `48e1a29` | `16595ee` | （v0.0.2 發布套件所對應的提交） |
| `6158826` | `9ed167f` | `v0.0.3` |

三個標籤以相同名稱重新建立在新提交上。
