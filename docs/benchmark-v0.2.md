# runX v0.2 開發版效能測試（實測）

所有數字都由 `scripts/bench/v0.2/bench.py` 在下列機器上**實際量測**，原始資料在 [`benchmark-v0.2.json`](benchmark-v0.2.json)。沒有量到的項目就不列出。

- Windows：AMD Ryzen 7 7445HS w/ Radeon 740M Graphics     , Microsoft Windows NT 10.0.26200.0（主機；也負責所有編譯）
- Linux：Linux 6.18.58.1-microsoft-standard-WSL2 x86_64（WSL2，執行在 Windows 上編譯的 ELF）
- macOS：27.0.1, Apple M2（Mac mini；在 Windows 上產生 arm64 目的檔，於 Mac 以 `cc` 連結）

方法：建置時間＝5 次完整 `runxc` 建置（含連結器）的中位數；執行時間＝暖機一次後 10 次執行的中位數（牆鐘時間，**包含行程啟動**；`empty` 是只有空 `--main` 的程式，代表啟動成本）；峰值記憶體：Windows 是 `GetProcessMemoryInfo` 的 `PeakWorkingSetSize`，Linux / macOS 是 `/usr/bin/time` 回報的最大常駐記憶體（包含 `time` 自己 fork 後 exec 前的少量頁面，看 `empty` 那一列）。Release = `-O 2`，Debug = `-g`（opt-level 0、所有區域變數在記憶體中、PDB）。C 參考：MSVC 14.44 `cl /O2`（僅 Windows）。

測試程式（`scripts/bench/v0.2/`）：`fib` 遞迴 fib(35)；`sort` 6000 個 LCG 亂數的泡沫排序（陣列、範圍檢查）；`strings` 300 萬次 `string.from_int`、逐位元組掃描、`slice`、`concat`；`multifile` 三個檔案的專案（模組函數、常數、全域變數）500 萬次迴圈。

## Windows x64

| 測試 | 建置時間 | 執行時間（中位數） | 峰值記憶體 | 執行檔大小 |
| --- | --- | --- | --- | --- |
| empty (release) | 58.9 ms | 20.28 ms | 4.8 MiB | 2,560 B |
| empty (debug) | 63.3 ms | 20.79 ms | 4.8 MiB | 3,072 B |
| empty (c-msvc-O2) | 105.4 ms | 21.45 ms | 5.0 MiB | 108,032 B |
| fib (release) | 62.1 ms | 72.24 ms | 4.8 MiB | 3,072 B |
| fib (debug) | 64.6 ms | 74.07 ms | 4.8 MiB | 3,584 B |
| fib (c-msvc-O2) | 108.7 ms | 51.29 ms | 5.0 MiB | 140,288 B |
| sort (release) | 61.4 ms | 34.44 ms | 4.8 MiB | 4,608 B |
| sort (debug) | 64.9 ms | 59.37 ms | 4.9 MiB | 5,120 B |
| sort (c-msvc-O2) | 111.0 ms | 32.27 ms | 5.0 MiB | 140,800 B |
| strings (release) | 60.6 ms | 153.62 ms | 143.0 MiB | 4,096 B |
| strings (debug) | 66.2 ms | 165.51 ms | 143.0 MiB | 4,608 B |
| multifile (release) | 61.4 ms | 42.99 ms | 4.8 MiB | 4,096 B |
| multifile (debug) | 63.2 ms | 49.51 ms | 4.8 MiB | 4,608 B |

## Linux x86_64（WSL2）

| 測試 | 建置時間（Windows 上交叉編譯） | 執行時間 | 峰值記憶體 | 執行檔大小 |
| --- | --- | --- | --- | --- |
| empty | 48.4 ms | 6.56 ms | 392.0 KiB | 992 B |
| fib | 48.9 ms | 59.49 ms | 392.0 KiB | 1,584 B |
| sort | 53.1 ms | 20.49 ms | 392.0 KiB | 3,432 B |
| strings | 57.3 ms | 83.30 ms | 91.5 MiB | 3,224 B |
| multifile | 53.5 ms | 29.68 ms | 392.0 KiB | 2,224 B |

## macOS arm64（Apple M2）

| 測試 | 目的檔產生時間（Windows） | 執行時間 | 峰值記憶體 | 執行檔大小 |
| --- | --- | --- | --- | --- |
| empty | 16.7 ms | 3.79 ms | 1.6 MiB | 16,888 B |
| fib | 16.4 ms | 46.59 ms | 1.5 MiB | 33,568 B |
| sort | 18.9 ms | 22.00 ms | 1.6 MiB | 33,784 B |
| strings | 16.5 ms | 62.66 ms | 93.5 MiB | 33,832 B |
| multifile | 19.5 ms | 26.03 ms | 1.5 MiB | 50,184 B |

## 比較（由上表計算，扣除 `empty` 的啟動時間）

- **fib(35)**：runX release 52.0 ms，MSVC /O2 29.8 ms → runX 約慢 1.74 倍（遞迴呼叫是 Cranelift 與 MSVC 差距最大的地方）。Debug 53.3 ms。
- **sort**：runX release 14.2 ms（每次存取都檢查範圍），MSVC /O2 10.8 ms → 1.31 倍。Debug 38.6 ms（所有變數都在記憶體中）。
- **執行檔大小**：runX 3,072–4,608 B；MSVC（靜態 CRT）140,288–140,800 B。Debug 版本只多 512 B（除錯資訊在 PDB 中）。
- **建置時間**：runX 約 62 ms（其中大部分是 link.exe），MSVC `cl /O2` 約 109 ms。
- **記憶體**：`strings` 的峰值是 143.0 MiB（Windows）/ 91.5 MiB（Linux）/ 93.5 MiB（macOS），因為 **runX 目前不會釋放記憶體**：每個 `string.from_int` 都配置新的記憶體直到程式結束。這是已知限制，記錄在語言規格第 14.4 節。其他測試的記憶體與空程式相同。
