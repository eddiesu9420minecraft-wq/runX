# runX 效能與執行檔體積量測
#
# 量測項目：
#   - Hello World 執行檔大小（v0.0.1 與 v0.0.2，Windows / Linux，x86_64 / ARM64）
#   - 編譯時間（runxc 單檔模式：只產生目的檔、完整產生執行檔）
#   - 啟動時間（Windows：本機；Linux：WSL），以 Rust 的 Hello World 作為參考
#   - Linux 最大常駐記憶體（/usr/bin/time）
#
# 用法：
#   cargo build --release
#   .\scripts\benchmark.ps1 -OldRunxc <v0.0.1 的 runxc.exe>

param(
    [string]$Runxc = "$PSScriptRoot\..\target\release\runxc.exe",
    [string]$OldRunxc = "",
    [int]$Runs = 200,
    [string]$Distro = "Ubuntu"
)

$ErrorActionPreference = "Continue"
$root = Resolve-Path "$PSScriptRoot\.."
$out = Join-Path $root "target\bench"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $out | Out-Null

$helloNew = Join-Path $root "examples\hello.rux"
$helloOld = Join-Path $out "hello_v001.rux"
# v0.0.1 只認得 --run … --end 區塊
(Get-Content -Raw -Encoding UTF8 $helloNew) -replace "--main", "--run" | Out-File -Encoding utf8 $helloOld
$accept = Join-Path $root "examples\v002_acceptance.rux"

function Wait-Runnable([string]$exe) {
    for ($i = 0; $i -lt 120; $i++) {
        try { $p = [System.Diagnostics.Process]::Start($exe); $p.WaitForExit(); return } catch { Start-Sleep -Milliseconds 500 }
    }
}

function Measure-Startup([string]$exe, [int]$n) {
    Wait-Runnable $exe
    $psi = New-Object System.Diagnostics.ProcessStartInfo $exe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $n; $i++) {
        $p = [System.Diagnostics.Process]::Start($psi)
        $null = $p.StandardOutput.ReadToEnd()
        $p.WaitForExit()
    }
    return $sw.Elapsed.TotalMilliseconds / $n
}

function Measure-Compile([string]$compiler, [string[]]$argv, [int]$n) {
    & $compiler @argv 2>$null | Out-Null   # 暖機
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $n; $i++) { & $compiler @argv 2>$null | Out-Null }
    return $sw.Elapsed.TotalMilliseconds / $n
}

$rows = New-Object System.Collections.Generic.List[string]
$rows.Add("| 程式 | 版本 | 目標 | 大小（bytes） |")
$rows.Add("| --- | --- | --- | ---: |")
$exes = @{}
foreach ($t in @("x86_64-windows", "aarch64-windows", "x86_64-linux", "aarch64-linux")) {
    $suffix = if ($t -like "*-windows") { ".exe" } else { "" }
    if ($OldRunxc) {
        $o = Join-Path $out "hello-v001-$t$suffix"
        & $OldRunxc $helloOld --target $t -o $o 2>$null
        if ($LASTEXITCODE -eq 0) { $rows.Add("| Hello World | v0.0.1 | $t | $((Get-Item $o).Length) |"); $exes["v001-$t"] = $o }
    }
    $n = Join-Path $out "hello-v002-$t$suffix"
    & $Runxc $helloNew --target $t -O 2 -o $n 2>$null
    $rows.Add("| Hello World | v0.0.2 | $t | $((Get-Item $n).Length) |"); $exes["v002-$t"] = $n
    $a = Join-Path $out "accept-v002-$t$suffix"
    & $Runxc $accept --target $t -O 2 -o $a 2>$null
    $rows.Add("| 驗收程式（函數 + Shell） | v0.0.2 | $t | $((Get-Item $a).Length) |"); $exes["accept-$t"] = $a
}

# 參考：Rust 的 Hello World（release，預設設定）
$rs = Join-Path $out "hello_rust.rs"
'fn main() { println!("Hello, runX!"); }' | Out-File -Encoding ascii $rs
& rustc -O $rs -o (Join-Path $out "hello-rust.exe") 2>$null
$rows.Add("| 參考：Rust Hello World（rustc -O） | — | x86_64-windows | $((Get-Item (Join-Path $out 'hello-rust.exe')).Length) |")

# 編譯時間
$ct = New-Object System.Collections.Generic.List[string]
$ct.Add("| 動作 | 平均時間（ms，$([Math]::Min($Runs, 20)) 次） |")
$ct.Add("| --- | ---: |")
$cn = [Math]::Min($Runs, 20)
$ct.Add("| v0.0.2 hello.rux → 目的檔（--emit obj） | {0:N1} |" -f (Measure-Compile $Runxc @($helloNew, "--emit", "obj", "-o", (Join-Path $out "t.o")) $cn))
$ct.Add("| v0.0.2 hello.rux → 執行檔（含 link.exe） | {0:N1} |" -f (Measure-Compile $Runxc @($helloNew, "-o", (Join-Path $out "t.exe")) $cn))
$ct.Add("| v0.0.2 驗收程式 → 目的檔 | {0:N1} |" -f (Measure-Compile $Runxc @($accept, "--emit", "obj", "-o", (Join-Path $out "t2.o")) $cn))
$ct.Add("| v0.0.2 驗收程式 → 執行檔（含 link.exe） | {0:N1} |" -f (Measure-Compile $Runxc @($accept, "-o", (Join-Path $out "t2.exe")) $cn))
if ($OldRunxc) {
    $ct.Add("| v0.0.1 hello.rux → 執行檔（含 link.exe） | {0:N1} |" -f (Measure-Compile $OldRunxc @($helloOld, "-o", (Join-Path $out "t3.exe")) $cn))
}

# 啟動時間（Windows）
$st = New-Object System.Collections.Generic.List[string]
$st.Add("| 程式 | 平台 | 平均啟動 + 結束時間（ms，$Runs 次） |")
$st.Add("| --- | --- | ---: |")
if ($OldRunxc) { $st.Add("| Hello World v0.0.1 | Windows x86_64 | {0:N2} |" -f (Measure-Startup $exes["v001-x86_64-windows"] $Runs)) }
$st.Add("| Hello World v0.0.2 | Windows x86_64 | {0:N2} |" -f (Measure-Startup $exes["v002-x86_64-windows"] $Runs))
$st.Add("| Rust Hello World | Windows x86_64 | {0:N2} |" -f (Measure-Startup (Join-Path $out "hello-rust.exe") $Runs))

# Linux（WSL）：啟動時間與最大常駐記憶體
$mem = New-Object System.Collections.Generic.List[string]
if (Get-Command wsl.exe -ErrorAction SilentlyContinue) {
    $wslOut = (wsl.exe -d $Distro -- wslpath -a ($out -replace '\\', '/')).Trim()
    $sh = @"
#!/bin/bash
rm -rf /tmp/runx-bench && mkdir -p /tmp/runx-bench && cp '$wslOut'/hello-v00?-x86_64-linux '$wslOut'/accept-v002-x86_64-linux /tmp/runx-bench/ && cd /tmp/runx-bench
t() { local s=`$(date +%s%N); for i in `$(seq $Runs); do "`$@" > /dev/null; done; local e=`$(date +%s%N); echo "scale=3; (`$e - `$s) / $Runs / 1000000" | bc; }
echo "v001 `$(t ./hello-v001-x86_64-linux)"
echo "v002 `$(t ./hello-v002-x86_64-linux)"
echo "true `$(t /bin/true)"
echo "rss_v002 `$(/usr/bin/time -f %M ./hello-v002-x86_64-linux 2>&1 >/dev/null)"
echo "rss_accept `$(/usr/bin/time -f %M ./accept-v002-x86_64-linux 2>&1 >/dev/null | tail -1)"
echo "rss_true `$(/usr/bin/time -f %M /bin/true 2>&1 >/dev/null)"
"@
    [System.IO.File]::WriteAllText((Join-Path $out "linux.sh"), ($sh -replace "`r`n", "`n"))
    $lines = wsl.exe -d $Distro -- bash "$wslOut/linux.sh"
    $kv = @{}
    foreach ($l in $lines) { $p = $l -split ' ', 2; if ($p.Count -eq 2) { $kv[$p[0]] = $p[1] } }
    if ($OldRunxc) { $st.Add("| Hello World v0.0.1 | Linux x86_64（WSL，ext4） | $($kv['v001']) |") }
    $st.Add("| Hello World v0.0.2 | Linux x86_64（WSL，ext4） | $($kv['v002']) |")
    $st.Add("| /bin/true（參考） | Linux x86_64（WSL，ext4） | $($kv['true']) |")
    $mem.Add("| 程式 | 最大常駐記憶體（KB，Linux x86_64 / WSL，/usr/bin/time %M） |")
    $mem.Add("| --- | ---: |")
    $mem.Add("| Hello World v0.0.2 | $($kv['rss_v002']) |")
    $mem.Add("| 驗收程式 v0.0.2（最大值包含 /bin/sh 子程序） | $($kv['rss_accept']) |")
    $mem.Add("| /bin/true（參考） | $($kv['rss_true']) |")
}

$report = @(
    "## 執行檔大小", "", $rows, "",
    "## 編譯時間（Windows x86_64，runxc release 版）", "", $ct, "",
    "## 啟動時間", "", $st, "",
    "## 記憶體", "", $mem, ""
) | ForEach-Object { $_ }
$report | Out-File -Encoding utf8 (Join-Path $out "benchmark.md")
$report | Write-Host
