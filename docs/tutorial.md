# runX 語法教學

本教學依照 runX v0.1.0-alpha 實際支援的語法撰寫。文件中每一段 `rux` 程式碼都是完整的程式，測試 `tests/docs_examples.rs` 會用 `runxc check` 逐段檢查，確保範例能夠編譯。

完整規則請看 [語言規格](language-spec.md)，命令列用法請看 [CLI 文件](cli.md)。

## 1. 第一個程式

```rux
--init using io

--main
    io.print("你好，runX")
--end
```

```powershell
runxc hello.rux -o hello.exe
.\hello.exe
```

- `--init using io` 載入 `io` 函式庫，必須寫在檔案最前面。
- `--main` … `--end` 是主程式區塊，一個程式最多一個。
- 單檔模式（`runxc 檔案.rux`）只編譯，不會執行程式。

## 2. 變數與型別

```rux
--init using io
--init using string

--main
    int age = 18
    bool adult = age >= 18
    string name = "Pikara"

    io.print(age)
    io.print(adult)
    io.print(name)
    io.print(string.len(name))
--end
```

| 型別 | 說明 |
| --- | --- |
| `int` | 64 位元有號整數 |
| `bool` | `true` / `false` |
| `string` | 不可變的 UTF-8 字串；使用這個型別需要 `--init using string` |

runX 不會隱含轉型：`if x` 是錯誤，請寫 `if x != 0`。

## 3. 運算

```rux
--init using io

--main
    int a = 17
    int b = 5

    io.print(a + b)
    io.print(a - b)
    io.print(a * b)
    io.print(a / b)
    io.print(a % b)

    int total = 10
    total += 5
    total *= 2
    io.print(total)

    io.print(a > b && b > 0)
    io.print(!(a == b))
--end
```

- `/` 向零截斷；`%` 的符號與被除數相同。
- 除以 0 或對 0 取餘數會在執行時回報錯誤，程式以結束碼 1 結束。
- 整數溢位會環繞（wrapping）。

## 4. 函數

```rux
--init using io

square(int n) -> int {
    return n * n
}

greet {
    io.print("hello")
}

--main
    greet()
    io.print(square(12))
--end
```

- 宣告函數不需要 `fn` 關鍵字：`名稱(參數) -> 回傳型別 { … }`。
- 沒有參數時可以省略括號；呼叫時一定要加括號。
- 函數可以在宣告前呼叫，也可以遞迴。
- 有回傳型別的函數，每一條路徑都必須 `return`。

## 5. 條件與迴圈

```rux
--init using io

grade(int score) {
    if score >= 90 {
        io.print("A")
    } else if score >= 60 {
        io.print("PASS")
    } else {
        io.print("FAIL")
    }
}

--main
    grade(95)
    grade(70)
    grade(30)

    int i = 0
    while i < 3 {
        i += 1
    }
    io.print(i)

    for n in 1..=5 {
        if n == 2 {
            continue
        }
        if n == 4 {
            break
        }
        io.print(n)
    }
--end
```

- 條件必須是 `bool`。
- `for i in a..b` 不含結尾，`a..=b` 含結尾；範圍端點只在進入迴圈時計算一次，迴圈變數是唯讀的。
- `break` / `continue` 作用於最內層的迴圈。

## 6. 全域變數與 `--run`

```rux
--init using io
--init using string

int counter = 0

increment {
    counter += 1
}

show(string label) {
    io.write(label)
    io.print(counter)
}

--run increment
--run increment
--run show("counter = ")
```

- 全域變數的初始值必須是編譯期常數。
- `--run 函數` 依照在原始碼中的順序執行；`--main` 區塊也會依它的位置執行。

## 7. 執行系統命令

```rux
--init using io
--init using shell

--main
    int code = shell("echo runX")
    io.print(code)
--end
```

- `shell("…")` 只在**編譯出的程式執行時**才會執行；runxc 編譯時不會執行任何使用者程式碼或命令。
- 命令會原封不動地交給 `cmd.exe` 或 `/bin/sh`。**不要把來自檔案、網路或使用者輸入的文字放進 `shell(…)`**，請參考 [SECURITY.md](../SECURITY.md)。

## 8. 專案模式

```powershell
runxc new HelloWorld
cd HelloWorld
runxc run
```

`runxc new` 會產生 `main.rux` 與 `runx.toml`。`runx.toml` 的 `build.auto_run` 預設為 `false`；設成 `true` 時，`runxc build` 編譯成功後會執行程式。

## 9. 常見錯誤

錯誤訊息會附錯誤代碼、位置與建議：

```text
error[E0222]: mismatched types: expected `bool`, found `int`
```

錯誤代碼一覽在 [語言規格](language-spec.md) 的「診斷」章節。

## 10. 保留功能

`--init using ui` 目前會回報 `E0229`。`ui` 這個名稱保留給未來的 Rust 原生 UI Runtime，設計草案見 [ui-runtime.md](ui-runtime.md)。目前**尚未提供**任何 GUI 功能。
