# Security / 安全性

## Reporting a vulnerability / 回報漏洞

Please report security issues privately through GitHub: **Security → Report a vulnerability** on this repository (private vulnerability reporting). Do not open a public issue for an unfixed vulnerability.

請透過本倉庫的 **Security → Report a vulnerability**（私人回報）告知安全問題；未修正的漏洞請不要公開開 Issue。

runX is alpha software. Only the latest release receives fixes. / runX 目前為 Alpha 版，只修正最新版本。

## Security model / 安全模型

| Topic | Behaviour |
| --- | --- |
| Compiling | `runxc <file>`, `runxc check` and `runxc build --no-run` never execute user code, shell commands or build scripts. Global initial values must be compile-time constants; the compiler never calls user functions. |
| **`runxc build` with `auto_run = true`** | Runs the freshly built program, including any `shell(…)` it contains. **Treat `runxc build` / `runxc run` in a project you did not write like running its code.** Use `runxc build --no-run` or `runxc check` to inspect untrusted projects. |
| `shell(cmd)` | Passes the command unchanged to `cmd.exe /d /s /c` (Windows) or `/bin/sh -c` (Linux/macOS). Metacharacters take effect; never build commands from untrusted text. No privilege elevation is performed. |
| Generated programs | Bounds-checked integer division/remainder (runtime error, exit 1); wrapping integer arithmetic; no runX-level stack-overflow guard (the OS terminates the program). |
| `runxc clean` | Deletes only files whose SHA-256 matches the record runxc wrote when it built them. |
| Linkers | runxc runs the system linker it finds (or the one given with `--linker`) with fixed arguments. |
| VS Code extension | Honors Workspace Trust: untrusted workspaces never build or run programs. |

| 主題 | 行為 |
| --- | --- |
| 編譯 | `runxc <檔案>`、`runxc check`、`runxc build --no-run` 不會執行任何使用者程式碼、系統命令或建置腳本；全域變數初始值必須是編譯期常數。 |
| **`auto_run = true` 時的 `runxc build`** | 會執行剛建置好的程式（包含其中的 `shell(…)`）。**對別人寫的專案執行 `runxc build` / `runxc run`，等同執行它的程式碼。** 檢查不信任的專案請用 `runxc build --no-run` 或 `runxc check`。 |
| `shell(cmd)` | 命令原封不動交給 `cmd.exe` 或 `/bin/sh`，特殊字元會生效；不要用不信任的文字組合命令；不會提升權限。 |
| `runxc clean` | 只刪除 SHA-256 與 runxc 建置紀錄相符的檔案。 |

## Release integrity / 發布完整性

Every release asset is listed in `SHA256SUMS.txt` and has a minisign signature (`<asset>.sig`) made with the Pikara release key:

```
Key ID: 13216449EEB947A5
untrusted comment: minisign public key: 13216449EEB947A5
RWSlR7nuSWQhE9s9CCAGzUM4H8Q4rZRjn4HDnbnPeyvAcwxg/8nbCm5e
```

Verify with [minisign](https://jedisct1.github.io/minisign/): `minisign -Vm runxc-….zip -P RWSlR7nuSWQhE9s9CCAGzUM4H8Q4rZRjn4HDnbnPeyvAcwxg/8nbCm5e -x runxc-….zip.sig` (the `.sig` files are in the Tauri/minisign base64 format; decode with `base64 -d` first if your minisign build does not accept it). Create Your World verifies the SHA-256, the GitHub digest and this signature before installing, and refuses the install if any check fails.

The binaries are not Authenticode-signed (Windows) or notarized (macOS); Windows SmartScreen or macOS Gatekeeper may warn on first run.
