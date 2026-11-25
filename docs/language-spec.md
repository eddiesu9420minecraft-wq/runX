# runX 語言規格（v0.0.2）

本文件描述 runX v0.0.2 實際實作的語法與語意。除了 `--init` 與 `using` 之外，語法仍可能在之後的版本調整。

## 1. 原始碼

- 副檔名：`.rux`；編碼：UTF-8（可有 BOM）。
- 換行是陳述句的分隔符號；空白與 Tab 不具意義（縮排只為了閱讀）。
- 註解：`//` 到行尾。

## 2. 詞法

| 類別 | 內容 |
| --- | --- |
| 指令 | `--init`、`--run`、`--main`、`--end`（`--` 後面緊接字母才是指令） |
| 關鍵字 | `using`、`return` |
| 識別字 | 以 Unicode 字母或 `_` 開頭，之後可接字母、數字、`_`（例如 `add`、`計算`） |
| 整數字面值 | `0` ～ `9223372036854775807`，可用 `_` 分隔：`1_000_000` |
| 字串字面值 | `"…"`，跳脫字元：`\n` `\t` `\r` `\0` `\\` `\"`；不可跨行 |
| 運算子與符號 | `+ - * /`、`=`、`->`、`( ) { } , .` |

## 3. 程式結構

```text
program   := NL* init* item*
init      := "--init" "using" IDENT NL+
item      := function | run | main
function  := IDENT ("(" params? ")")? ("->" TYPE)? "{" NL* stmt* "}" NL+
params    := TYPE IDENT ("," TYPE IDENT)*
run       := "--run" (IDENT | IDENT "(" args? ")") NL+
main      := "--main" NL stmt* "--end" NL+
stmt      := TYPE IDENT "=" expr
           | IDENT "=" expr
           | "return" expr?
           | call
expr      := term (("+" | "-") term)*
term      := unary (("*" | "/") unary)*
unary     := "-" unary | primary
primary   := INT | STRING | IDENT | call | "(" expr ")"
call      := IDENT "(" args? ")" | IDENT "." IDENT "(" args? ")"
args      := expr ("," expr)*
TYPE      := "int" | "string"
```

規則：

1. 所有 `--init` 必須寫在函數、`--run`、`--main` 之前。
2. 函數宣告、`--run` 與 `--main` 可以任意交錯排列。
3. 一份程式至少要有一個 `--run` 或 `--main`（否則 E0102）。
4. `--main` 最多一個（E0106）。

## 4. 初始化指令

```rux
--init using io
--init using string
--init using shell
```

| 函式庫 | 提供 |
| --- | --- |
| `io` | `io.print(x)`、`io.write(x)` |
| `string` | `string` 型別、`string.len(s)` |
| `shell` | `shell(command)` |

使用未載入的函式庫是編譯錯誤（E0203）。重複載入是錯誤（E0202）。

## 5. 型別

| 型別 | 說明 |
| --- | --- |
| `int` | 64 位元有號整數 |
| `string` | 不可變的 UTF-8 字串。使用 `string` 型別（變數、參數、回傳型別）需要 `--init using string`；字串字面值本身不需要 |
| void | 沒有宣告回傳型別的函數；不能當成值使用（E0210） |

沒有隱含轉型。

## 6. 執行指令

程式的執行順序就是 `--run` 指令與 `--main` 區塊在原始碼中的順序。函數宣告本身不會執行任何程式碼。所有執行指令都編譯進同一個原生進入點（`runx_main`），作業系統只看到一個進入點。

### 6.1 `--main` … `--end`

主要程式區塊。內容是一般陳述句，擁有自己的區域變數。`--end` 只用來結束 `--main`。

```rux
--main
    int a = 100
    io.print(a * 2)
--end
```

### 6.2 `--run <函數>`

單行指令，不需要 `--end`。

| 寫法 | 說明 |
| --- | --- |
| `--run main` | 執行無參數函數（可省略括號） |
| `--run add(100, 200)` | 執行帶參數的函數；參數只能是常數運算式或函數呼叫，不能引用變數 |
| `--run shell("echo 5")` | 執行 Shell 指令；結束碼非 0 時，整個程式以該結束碼結束 |

函數的回傳值會被捨棄。`--run io.print(1)` 之類的函式庫呼叫不允許（E0108）。

### 6.3 已淘汰：`--run` … `--end`

v0.0.1 的多行 `--run` 區塊仍可使用，語意與 `--main` 完全相同，但會產生警告 W0001。它也算在「最多一個 `--main`」的限制內。

### 6.4 `main` 不是特殊名稱

名為 `main` 的函數只是普通函數，不會自動執行，也與 `--main` 指令無關。

## 7. 函數

runX 不使用 `fn`、`def`、`function` 等關鍵字。

```rux
show {                            // 無參數、無回傳值（可省略括號）
    io.print(6)
}

add(int a, int b) -> int {        // 參數與回傳值
    return a + b
}

greet(string who) -> string {
    return who
}
```

- 呼叫時**必須**加括號：`show()`、`add(1, 2)`。只有 `--run show` 可以省略。
- 支援前向引用（可以呼叫寫在後面的函數）、互相呼叫與遞迴。
- 參數數量與型別必須一致（E0205、E0206）。
- 有回傳型別的函數必須有 `return <值>`（E0219），型別必須相符（E0218）。
- void 函數可以用 `return` 提早結束，但不能回傳值（E0216）。
- `return` 之後的陳述句不會執行（警告 W0002）。
- 函數名稱不能重複（E0213），也不能使用保留字或標準函式庫名稱：`int`、`string`、`void`、`return`、`using`、`io`、`shell`（E0214）。
- 參數名稱不能重複（E0208）。

> v0.0.2 沒有條件判斷，因此遞迴函數無法終止；遞迴的底層機制（自我呼叫）已實作，待日後加入 `if` 才能實際使用。

## 8. 作用域

- 每個函數有獨立的作用域；參數就是該函數的區域變數。
- `--main` 有自己的作用域。
- `--run` 的參數沒有任何變數可用。
- 沒有全域變數。函數看不到 `--main` 的變數，`--main` 也看不到函數內的變數（E0207）。
- 變數必須先宣告再使用；同一作用域不能重複宣告（E0208）。
- 參數以值傳遞：在函數內重新指定參數不影響呼叫端。

## 9. 陳述句與運算式

| 陳述句 | 說明 |
| --- | --- |
| `int x = 1` | 宣告並初始化 |
| `x = x + 1` | 重新指定（型別必須相同） |
| `return` / `return x` | 從函數返回 |
| `f(1)`、`io.print(x)` | 呼叫；其他運算式不能單獨成為陳述句（E0212） |

整數運算：

- `+` `-` `*` 溢位時採二補數環繞（wrapping）。
- `/` 向 0 截斷；除以 0 會輸出 `runX runtime error: division by zero` 到標準錯誤，並以結束碼 1 結束。
- int 最小值 `/ -1` 依環繞語意得到 int 最小值。
- 字串不支援任何運算子（`"a" + "b"` 是 E0211）。

## 10. 標準函式庫

| 函式 | 型別 | 說明 |
| --- | --- | --- |
| `io.print(x)` | `int` 或 `string` → void | 輸出並換行 |
| `io.write(x)` | `int` 或 `string` → void | 輸出，不換行 |
| `string.len(s)` | `string` → `int` | UTF-8 位元組長度 |
| `shell(cmd)` | `string` → `int` | 執行 Shell 指令並回傳結束碼 |

### 10.1 `shell`

`shell` 在**產生的原生程式執行時**才執行，編譯器絕不會在編譯期間執行它。

| 平台 | 實作 |
| --- | --- |
| Windows | `CreateProcessW` 啟動 `GetSystemDirectoryW()\cmd.exe`，命令列為 `cmd.exe /d /s /c "<指令>"`；指令以 `MultiByteToWideChar(CP_UTF8)` 轉為 UTF-16，支援 Unicode 指令與路徑 |
| Linux | 系統呼叫 `clone(SIGCHLD)` 建立子程序，子程序 `execve("/bin/sh", ["sh", "-c", 指令], environ)`，父程序 `wait4` 等待（EINTR 會重試） |
| macOS | libSystem 的 `posix_spawn("/bin/sh", ["sh", "-c", 指令])` 與 `waitpid`（**尚未實際測試**） |

- 子程序繼承標準輸入、輸出與錯誤。
- 回傳值：Windows 為完整的 32 位元結束碼；Linux / macOS 正常結束時為 0–255，被訊號終止時為 128 + 訊號編號。
- 無法啟動（例如找不到 `/bin/sh`）時輸出 `runX runtime error: failed to start shell` 到標準錯誤並回傳 -1；`--run shell(…)` 遇到這種情況時以 127 結束。
- 不會提升權限（不使用 `runas`、`sudo` 等）。

**Shell 注入風險**：指令會原封不動交給 `cmd.exe` 或 `/bin/sh` 解析。`&`、`|`、`;`、`>`、`$()`、`%VAR%` 等符號都會生效。請只執行你完全信任的指令，不要把來自外部（檔案、網路、使用者輸入）的文字放進 `shell(…)`。字串中的 `\0` 會截斷指令。

## 11. 診斷

所有診斷都有代碼與「檔案:行:列」位置。

| 代碼 | 說明 |
| --- | --- |
| E0001–E0005 | 詞法錯誤（無法識別的字元、未結束的字串、無效跳脫、整數超出範圍、未知指令） |
| E0101 | 非預期的 Token |
| E0102 | 程式沒有任何 `--run` 或 `--main` |
| E0103 | `--main`（或舊版 `--run`）區塊缺少 `--end` |
| E0104 | 陳述句寫在 `--main` 區塊或函數之外 |
| E0105 | `--init` 寫在其他項目之後 |
| E0106 | 超過一個 `--main` 區塊 |
| E0108 | `--run` 的目標不是函數或 `shell(…)` |
| E0109 | 函數缺少 `}` |
| E0201 | 未知的函式庫 |
| E0202 | 函式庫重複載入 |
| E0203 | 函式庫尚未載入 |
| E0204 | 函式庫沒有此函式 |
| E0205 | 參數數量錯誤 |
| E0206 | 型別不符 |
| E0207 | 未定義的變數 |
| E0208 | 變數或參數重複宣告 |
| E0209 | 未知的型別 |
| E0210 | void 運算式被當成值 |
| E0211 | 運算子不能用於此型別 |
| E0212 | 沒有作用的運算式陳述 |
| E0213 | 函數重複宣告 |
| E0214 | 函數名稱是保留字或標準函式庫名稱 |
| E0216 | void 函數回傳了值 |
| E0217 | 有回傳型別的函數使用了沒有值的 `return` |
| E0218 | 回傳型別不符 |
| E0219 | 有回傳型別的函數沒有 `return` |
| E0220 | `return` 寫在函數之外 |
| E0221 | 未定義的函數 |
| E0300 | `runx.toml` 設定錯誤（`runxc check --message-format json`） |
| W0001 | 已淘汰的 `--run` … `--end` 區塊 |
| W0002 | `return` 之後的程式碼不會執行 |

## 12. 程式結束

- 所有執行指令依序完成後，程式以結束碼 0 結束。
- 除以 0：結束碼 1。
- `--run shell(…)` 失敗：子程序的結束碼（啟動失敗為 127）。
