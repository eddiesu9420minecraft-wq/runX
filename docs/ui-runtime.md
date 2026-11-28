# Rust 原生 UI Runtime 整合介面（預留，尚未實作）

> **狀態：設計草案。** v0.1.0-alpha 沒有任何 GUI 功能。這份文件只說明保留了什麼，以及未來整合時要遵守的界線。
> English summary at the end.

## 目標

未來讓 runX 程式透過 `--init using ui` 建立跨平台原生 GUI 應用程式（Windows、macOS、Linux）。runX 只負責語言與編譯；視窗、事件迴圈、繪製與無障礙由一個獨立的 **Rust 原生 UI Runtime** 函式庫提供。

## 目前已保留的部分（v0.1.0-alpha）

| 項目 | 內容 | 驗證 |
| --- | --- | --- |
| 函式庫名稱 `ui` | `--init using ui` 或 `ui.xxx(...)` 回報 `E0229`，說明這個名稱保留給 UI Runtime、目前不可用；不會被當成「未知的函式庫」 | `typeck::tests::library_errors` |
| 保留清單 | `src/stdlib.rs` 的 `RESERVED_LIBRARIES` / `reserved_library()` | 同上 |

除此之外沒有任何 UI 相關程式碼；不要把這份文件當成已完成的功能。

## 計畫中的整合方式（草案，可能變更）

1. **呼叫慣例**：runX 編譯出的函式以平台原生呼叫慣例呼叫 UI Runtime 匯出的 C ABI 函式（`extern "C"`），名稱前綴 `runx_ui_`。runX 的 `int` 對應 `i64`、`bool` 對應 `u8`、`string` 對應（指標, 位元組長度）的 UTF-8 切片。
2. **連結**：UI Runtime 以靜態函式庫（`.lib` / `.a`）提供；只有使用 `ui` 的程式才連結它，其他程式的大小與相依性不受影響（與 `shell` 執行期相同的原則）。
3. **事件迴圈**：由 UI Runtime 擁有主執行緒的事件迴圈；runX 函式以回呼方式註冊（例如按鈕點擊），回呼在 UI 執行緒上執行。
4. **語言端**：需要新增的語言功能（例如函式參照，用來註冊回呼）會先寫進語言規格，再實作；不會為了 GUI 改變既有語法。
5. **安全**：UI Runtime 不提供執行任意命令的能力；檔案與網路存取沿用未來的標準函式庫權限設計。
6. **平台驗證**：沿用本專案的原則——沒有在實機上執行過的平台，一律標記為「未驗證」。

## 不在範圍內

- 在 runxc 編譯時執行 UI 程式碼。
- 內嵌網頁引擎（WebView）作為 UI Runtime 的預設實作。

---

### English summary

**Status: design draft; v0.1.0-alpha has no GUI features.** The only thing in place is the reserved library name `ui`: `--init using ui` (or `ui.…` calls) reports `E0229` ("reserved for the native UI runtime … not available in this version"), implemented by `RESERVED_LIBRARIES` / `reserved_library()` in `src/stdlib.rs` and covered by `typeck::tests::library_errors`.

The plan is for a separate Rust UI runtime to export a C ABI (`runx_ui_*`, `int`→`i64`, `bool`→`u8`, `string`→UTF-8 pointer + length), shipped as a static library that is linked only into programs that use `ui`. The runtime would own the main-thread event loop, with runX functions registered as callbacks; any language features this needs (such as function references) will be specified before they are implemented. Platforms stay "unverified" until they run on real hardware.
