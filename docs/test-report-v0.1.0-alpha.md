# runX v0.1.0-alpha 測試報告（2026-11-28）

所有結果都是實際執行得到的；沒有執行的項目標記為「未測試」。

## 自動測試（GitHub Actions，commit `7e8412e`）

| 環境 | 結果 | 說明 |
| --- | --- | --- |
| Windows x64（windows-latest） | ✅ 184 項 | 單元測試＋端到端：實際編譯、以 MSVC `link.exe` 連結並執行原生程式 |
| Linux x64（ubuntu-22.04） | ✅ | 以 `rust-lld` 連結並執行 |
| macOS ARM64（macos-15） | ✅ | 以 `cc` 連結並在 runner 上執行（含 `shell`、遞迴、控制流程） |
| macOS x64（macos-15-intel） | ✅ | 同上 |
| VS Code 擴充套件 | ✅ 21 項 | Node 22 |
| 相依套件稽核（RustSec） | ✅ | 無已知漏洞 |

第一次 CI 發現並修正的問題（都是測試本身的假設，編譯器沒有修改）：
- 日誌測試假設主機只有 Windows / Linux，現在認得 macOS。
- 驗收程式「≤ 8 KiB」的大小限制不適用 macOS。Mach-O 會依分頁對齊，實測大小：x86_64 12,816 bytes，ARM64 50,216 bytes；Windows 仍是 4,096 bytes。
- Node 22 的 `node --test` 不接受資料夾參數，改用 glob。

## 發布檔（Release workflow run 46102609581）

- 四個平台都由 CI 建置，建置前先跑完整測試。`SHA256SUMS.txt` 重新下載後逐一比對：4/4 OK。
- 簽章：以 Pikara 發布金鑰（minisign，Key ID `13216449EEB947A5`）在維護者電腦上簽署。用 Create Your World 的驗證程式（`pikara-secure`）檢查：4/4 有效；在檔案尾端加 1 個位元組後被拒絕（`signature verification failed`）。

## 本機實測（下載的發布檔）

| 平台 | 測試 | 結果 |
| --- | --- | --- |
| Windows x64 | `runxc --version` | `runxc 0.1.0-alpha (runX v0.1.0-alpha, backend: Cranelift)` |
| Windows x64 | 編譯 `examples/v003_acceptance.rux` | 4,096 bytes 執行檔，輸出正確，結束碼 0 |
| Windows x64 | `runxc new Demo` → `runxc run` | 輸出 `Hello, runX!`，結束碼 0 |
| Linux x64 | WSL Ubuntu：版本、編譯驗收程式 | 2,120 bytes 執行檔，輸出正確 |
| macOS ARM64 / x64 | 使用者的 Mac | **未測試**（只有 CI runner 上的自動測試） |
| Windows ARM64、Linux ARM64 | — | 沒有發布檔；可以用 `--target` 交叉編譯出目的檔或執行檔，但沒有在實機上執行 |

## Create Your World 整合（隔離測試）

測試環境：
- Create Your World 在隱藏桌面執行，資料夾設為 `PIKARA_CYW_DATA_DIR`；
- PATH 寫入測試用登錄機碼 `PIKARA_CYW_ENV_KEY`，**沒有修改使用者真正的 PATH**；
- 測試前的狀態：已安裝 runxc v0.0.3，並已加入 PATH。

結果：**18/18 通過**。

| 項目 | 結果 |
| --- | --- |
| 列表與介面 | 列為「開發工具」、Alpha 頻道、需要簽章；全部 / 應用程式 / 開發工具三個分頁正常；Pikara Science Studio 不受影響 |
| 「開啟」命令列工具 | 會拒絕並說明用法，不會閃出主控台視窗 |
| 更新 v0.0.3 → v0.1.0-alpha | GitHub digest、SHA256SUMS、簽章三項都通過；舊版保留 |
| PATH 副本跟隨版本 | 更新、回復、切換時都會跟著改變（以 SHA-256 與 `runxc --version` 確認） |
| 從新終端機的 PATH 執行 runxc | 能編譯程式，程式輸出正確 |
| 從 PATH 移除、重新加入 | 都正常 |
| 解除安裝 | 版本、PATH 副本與 PATH 項目都清除 |
| 重新全新安裝 | 簽章驗證通過 |

## 未完成 / 未驗證
- macOS 與 Linux 的 PATH 整合（在 `~/.local/bin` 建立符號連結）：只有程式碼，**沒有實機測試**。
- 使用者真正的 PATH（`HKCU\Environment`）：使用的程式碼路徑相同，但測試只寫入測試用機碼。
- Rust 原生 UI Runtime：只保留了介面（`E0229`），**沒有 GUI 功能**。
- 執行檔沒有 Authenticode 簽章；macOS 執行檔只有 ad-hoc 簽章，沒有公證。
