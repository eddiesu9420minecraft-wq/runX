# runX tutorial

This tutorial covers the syntax that runX v0.1.0-alpha actually supports. Every `rux` code block below is a complete program, and the test `tests/docs_examples.rs` runs `runxc check` on each one so the examples always compile.

For the full rules see the [language specification](language-spec.md) (Traditional Chinese). For the command line, see the [CLI reference](cli.en.md).

## 1. First program

```rux
--init using io

--main
    io.print("Hello, runX")
--end
```

```powershell
runxc hello.rux -o hello.exe
.\hello.exe
```

- `--init using io` loads the `io` library and must come first in the file.
- `--main` … `--end` is the main block; a program has at most one.
- Single-file mode (`runxc file.rux`) only compiles; it never runs the program.

## 2. Variables and types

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

| Type | Meaning |
| --- | --- |
| `int` | 64-bit signed integer |
| `bool` | `true` / `false` |
| `string` | Immutable UTF-8 string. Using it requires `--init using string` |

runX never converts implicitly: `if x` is an error; write `if x != 0`.

## 3. Operators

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

- `/` truncates toward zero; `%` takes the sign of the dividend.
- Division or remainder by zero is a runtime error, and the program exits with code 1.
- Integer overflow wraps.

## 4. Functions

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

- No `fn` keyword: `name(params) -> type { … }`.
- Parentheses are optional in a declaration without parameters, but a call always needs them.
- Functions can be called before they are declared, and can recurse.
- Every path of a function with a return type must `return`.

## 5. Conditions and loops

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

- Conditions must be `bool`.
- `for i in a..b` excludes the end and `a..=b` includes it. The bounds are evaluated once when the loop starts, and the loop variable is read-only.
- `break` / `continue` apply to the innermost loop.

## 6. Globals and `--run`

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

- Global initial values must be compile-time constants.
- `--run function` directives run in source order; the `--main` block also runs at its position.

## 7. Shell commands

```rux
--init using io
--init using shell

--main
    int code = shell("echo runX")
    io.print(code)
--end
```

- `shell("…")` runs only **when the compiled program runs**. runxc never executes user code or commands while compiling.
- The command goes to `cmd.exe` or `/bin/sh` unchanged. **Never put text from files, the network or user input into `shell(…)`**; see [SECURITY.md](../SECURITY.md).

## 8. Projects

```powershell
runxc new HelloWorld
cd HelloWorld
runxc run
```

`runxc new` creates `main.rux` and `runx.toml`. `build.auto_run` in `runx.toml` defaults to `false`. When set to `true`, `runxc build` runs the program after a successful build.

## 9. Diagnostics

Errors carry a code, a location and a suggestion:

```text
error[E0222]: mismatched types: expected `bool`, found `int`
```

The list of codes is in the "診斷" (diagnostics) section of the [language specification](language-spec.md).

## 10. Reserved

`--init using ui` currently reports `E0229`. The name `ui` is reserved for a future Rust native UI runtime; the design draft is in [ui-runtime.md](ui-runtime.md). **No GUI features exist yet.**
