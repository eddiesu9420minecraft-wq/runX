# runX benchmark (v0.0.3)
#
# Measures, with real runs only (nothing is estimated):
#   - executable size: runX v0.0.2 vs v0.0.3 vs equivalent Rust programs
#   - compile time of runxc (object file only / full executable incl. linker)
#   - process start-up time (Windows native, Linux x86_64 under WSL)
#   - CPU time of compute-bound programs (primes, fib, nested loops) vs Rust
#   - peak memory (Windows peak working set; Linux max RSS under WSL)
#
# The Rust programs read their inputs through std::hint::black_box and print
# their results, so LLVM cannot evaluate them at compile time; runX and Rust
# outputs are compared before any timing is reported.
#
# Usage:
#   cargo build --release
#   .\scripts\benchmark.ps1                      # v0.0.2 runxc taken from dist\ (released zip)
#   .\scripts\benchmark.ps1 -OldRunxc C:\path\to\v0.0.2\runxc.exe

param(
    [string]$Runxc = "$PSScriptRoot\..\target\release\runxc.exe",
    [string]$OldRunxc = "",
    [int]$Runs = 100,
    [int]$CompileRuns = 20,
    [int]$CpuRuns = 5,
    [string]$Distro = "Ubuntu"
)

$ErrorActionPreference = "Continue"
$root = Resolve-Path "$PSScriptRoot\.."
$bench = Join-Path $root "scripts\bench"
$out = Join-Path $root "target\bench"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $out | Out-Null

# ---- the released v0.0.2 compiler -------------------------------------------
if (-not $OldRunxc) {
    $zip = @(
        (Join-Path $root "dist\runx-v0.0.2-x86_64-windows.zip"),
        (Join-Path $root "dist\archive\v0.0.2\runx-v0.0.2-x86_64-windows.zip")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($zip) {
        Expand-Archive -Path $zip -DestinationPath (Join-Path $out "v002") -Force
        $OldRunxc = (Get-ChildItem (Join-Path $out "v002") -Recurse -Filter runxc.exe | Select-Object -First 1).FullName
    }
}
$oldVersion = if ($OldRunxc) { (& $OldRunxc --version 2>$null) -join " " } else { "not available" }
$newVersion = (& $Runxc --version 2>$null) -join " "

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class RunxMem {
    [StructLayout(LayoutKind.Sequential)]
    public struct PMC {
        public uint cb; public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize; public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage; public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage; public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage; public UIntPtr PeakPagefileUsage;
    }
    [DllImport("psapi.dll", SetLastError = true)]
    static extern bool GetProcessMemoryInfo(IntPtr h, out PMC c, uint cb);
    public static ulong PeakWorkingSet(IntPtr h) {
        PMC c; c.cb = (uint)Marshal.SizeOf(typeof(PMC));
        if (!GetProcessMemoryInfo(h, out c, c.cb)) return 0;
        return (ulong)c.PeakWorkingSetSize;
    }
}
"@

function Wait-Runnable([string]$exe) {
    # a freshly linked file may be held by the antivirus scanner for a moment
    for ($i = 0; $i -lt 120; $i++) {
        try {
            $psi = New-Object System.Diagnostics.ProcessStartInfo $exe
            $psi.UseShellExecute = $false
            $psi.RedirectStandardOutput = $true
            $p = [System.Diagnostics.Process]::Start($psi)
            $null = $p.StandardOutput.ReadToEnd()
            $p.WaitForExit()
            return
        } catch { Start-Sleep -Milliseconds 500 }
    }
}

# One run: wall time, peak working set, stdout, exit code.
function Invoke-Measured([string]$exe) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo $exe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $p = [System.Diagnostics.Process]::Start($psi)
    $stdout = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    $ms = $sw.Elapsed.TotalMilliseconds
    $peak = [RunxMem]::PeakWorkingSet($p.Handle)
    $r = [pscustomobject]@{ Ms = $ms; PeakKB = [math]::Round($peak / 1024); Stdout = $stdout.Trim(); Code = $p.ExitCode }
    $p.Dispose()
    return $r
}

function Measure-Startup([string]$exe, [int]$n) {
    Wait-Runnable $exe
    $total = 0.0
    for ($i = 0; $i -lt $n; $i++) { $total += (Invoke-Measured $exe).Ms }
    return $total / $n
}

function Measure-Compile([string]$compiler, [string[]]$argv, [int]$n) {
    & $compiler @argv 2>$null | Out-Null   # warm-up
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $n; $i++) { & $compiler @argv 2>$null | Out-Null }
    return $sw.Elapsed.TotalMilliseconds / $n
}

function Median([double[]]$xs) {
    $s = $xs | Sort-Object
    return $s[[int][math]::Floor($s.Count / 2)]
}

function Size([string]$f) { if (Test-Path $f) { (Get-Item $f).Length } else { "-" } }

$hello = Join-Path $root "examples\hello.rux"
$accept2 = Join-Path $root "examples\v002_acceptance.rux"
$accept3 = Join-Path $root "examples\v003_acceptance.rux"
$programs = [ordered]@{
    "hello"           = $hello
    "v002_acceptance" = $accept2
    "v003_acceptance" = $accept3
    "factorial"       = Join-Path $bench "factorial.rux"
    "loop"            = Join-Path $bench "loop.rux"
    "primes"          = Join-Path $bench "primes.rux"
    "fib"             = Join-Path $bench "fib.rux"
}

# ---- build everything ---------------------------------------------------------
$targets = @("x86_64-windows", "aarch64-windows", "x86_64-linux", "aarch64-linux")
$exe = @{}
foreach ($name in $programs.Keys) {
    foreach ($t in $targets) {
        $suffix = if ($t -like "*-windows") { ".exe" } else { "" }
        $o = Join-Path $out "$name-v003-$t$suffix"
        & $Runxc $programs[$name] --target $t -O 2 -o $o 2>$null
        if ($LASTEXITCODE -eq 0) { $exe["v003-$name-$t"] = $o }
        if ($OldRunxc -and ($name -eq "hello" -or $name -eq "v002_acceptance")) {
            $o = Join-Path $out "$name-v002-$t$suffix"
            & $OldRunxc $programs[$name] --target $t -O 2 -o $o 2>$null
            if ($LASTEXITCODE -eq 0) { $exe["v002-$name-$t"] = $o }
        }
    }
}
$rustNames = @("hello", "factorial", "loop", "primes", "fib")
$rustCompile = @{}
foreach ($name in $rustNames) {
    $src = Join-Path $bench "$name.rs"
    $o = Join-Path $out "$name-rust.exe"
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & rustc -O $src -o $o 2>$null
    $rustCompile[$name] = $sw.Elapsed.TotalMilliseconds
    $exe["rust-$name"] = $o
    $o = Join-Path $out "$name-rust-small.exe"
    & rustc -C opt-level=z -C panic=abort -C codegen-units=1 -C lto=fat -C strip=symbols $src -o $o 2>$null
    $exe["rustsmall-$name"] = $o
}

# ---- sizes ------------------------------------------------------------------
$sz = New-Object System.Collections.Generic.List[string]
$sz.Add("| Program | runX v0.0.2 | runX v0.0.3 | Rust ``rustc -O`` | Rust size-tuned* |")
$sz.Add("| --- | ---: | ---: | ---: | ---: |")
foreach ($name in $programs.Keys) {
    $v2 = if ($exe["v002-$name-x86_64-windows"]) { Size $exe["v002-$name-x86_64-windows"] } else { "-" }
    $v3 = Size $exe["v003-$name-x86_64-windows"]
    $r1 = if ($exe["rust-$name"]) { Size $exe["rust-$name"] } else { "-" }
    $r2 = if ($exe["rustsmall-$name"]) { Size $exe["rustsmall-$name"] } else { "-" }
    $sz.Add("| $name | $v2 | $v3 | $r1 | $r2 |")
}
$xs = New-Object System.Collections.Generic.List[string]
$xs.Add("| Program | x86_64-windows | aarch64-windows | x86_64-linux | aarch64-linux |")
$xs.Add("| --- | ---: | ---: | ---: | ---: |")
foreach ($name in $programs.Keys) {
    $cells = foreach ($t in $targets) { if ($exe["v003-$name-$t"]) { Size $exe["v003-$name-$t"] } else { "-" } }
    $xs.Add("| $name | $($cells -join ' | ') |")
}

# ---- compile time -------------------------------------------------------------
$ct = New-Object System.Collections.Generic.List[string]
$ct.Add("| Compile | runX v0.0.2 (ms) | runX v0.0.3 (ms) |")
$ct.Add("| --- | ---: | ---: |")
foreach ($name in @("hello", "v002_acceptance", "v003_acceptance", "factorial", "primes")) {
    $src = $programs[$name]
    foreach ($mode in @("obj", "exe")) {
        $argv = if ($mode -eq "obj") { @($src, "--emit", "obj", "-O", "2", "-o", (Join-Path $out "c.o")) } else { @($src, "-O", "2", "-o", (Join-Path $out "c.exe")) }
        $new = "{0:N1}" -f (Measure-Compile $Runxc $argv $CompileRuns)
        $old = "-"
        if ($OldRunxc -and ($name -eq "hello" -or $name -eq "v002_acceptance")) { $old = "{0:N1}" -f (Measure-Compile $OldRunxc $argv $CompileRuns) }
        $label = if ($mode -eq "obj") { "$name -> object file" } else { "$name -> executable (incl. link.exe)" }
        $ct.Add("| $label | $old | $new |")
    }
}
foreach ($name in $rustNames) { $ct.Add("| reference: rustc -O $name.rs (one run) | | {0:N0} |" -f $rustCompile[$name]) }

# ---- start-up and CPU (Windows) -----------------------------------------------
$st = New-Object System.Collections.Generic.List[string]
$st.Add("| Program | Platform | Mean start + exit (ms, $Runs runs) | Peak working set (KB) |")
$st.Add("| --- | --- | ---: | ---: |")
foreach ($k in @("v002-hello-x86_64-windows", "v003-hello-x86_64-windows", "rust-hello", "rustsmall-hello")) {
    if (-not $exe[$k]) { continue }
    $ms = Measure-Startup $exe[$k] $Runs
    $peak = (Invoke-Measured $exe[$k]).PeakKB
    $st.Add("| $k | Windows x86_64 | {0:N2} | $peak |" -f $ms)
}

$cpu = New-Object System.Collections.Generic.List[string]
$cpu.Add("| Program | Output (runX = Rust) | runX v0.0.3 median (ms) | runX min | Rust -O median (ms) | Rust min | runX / Rust | runX peak WS (KB) | Rust peak WS (KB) |")
$cpu.Add("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
foreach ($name in @("primes", "fib", "loop", "factorial")) {
    $a = $exe["v003-$name-x86_64-windows"]; $b = $exe["rust-$name"]
    Wait-Runnable $a; Wait-Runnable $b
    $ra = @(); $rb = @()
    for ($i = 0; $i -lt $CpuRuns; $i++) { $ra += Invoke-Measured $a; $rb += Invoke-Measured $b }
    $same = if ($ra[0].Stdout -eq $rb[0].Stdout) { "$($ra[0].Stdout) (match)" } else { "MISMATCH runX=$($ra[0].Stdout) rust=$($rb[0].Stdout)" }
    $ma = Median ($ra | ForEach-Object Ms); $mb = Median ($rb | ForEach-Object Ms)
    $na = ($ra | Measure-Object Ms -Minimum).Minimum; $nb = ($rb | Measure-Object Ms -Minimum).Minimum
    $line = "| $name | $same | {0:N1} | {1:N1} | {2:N1} | {3:N1} | {4:N2}x | $($ra[0].PeakKB) | $($rb[0].PeakKB) |" -f $ma, $na, $mb, $nb, ($ma / $mb)
    $cpu.Add($line)
}

# ---- Linux x86_64 under WSL ---------------------------------------------------
$lx = New-Object System.Collections.Generic.List[string]
if (Get-Command wsl.exe -ErrorAction SilentlyContinue) {
    $wslOut = (wsl.exe -d $Distro -- wslpath -a ($out -replace '\\', '/')).Trim()
    $sh = @"
#!/bin/bash
rm -rf /tmp/runx-bench && mkdir -p /tmp/runx-bench && cd /tmp/runx-bench
cp '$wslOut'/*-x86_64-linux . 2>/dev/null
t() { local s=`$(date +%s%N); for i in `$(seq $Runs); do "`$@" > /dev/null; done; local e=`$(date +%s%N); echo "scale=3; (`$e - `$s) / $Runs / 1000000" | bc; }
once() { local s=`$(date +%s%N); "`$@" > /dev/null; local e=`$(date +%s%N); echo "scale=1; (`$e - `$s) / 1000000" | bc; }
[ -f hello-v002-x86_64-linux ] && echo "start_v002 `$(t ./hello-v002-x86_64-linux)"
echo "start_v003 `$(t ./hello-v003-x86_64-linux)"
echo "start_true `$(t /bin/true)"
[ -f hello-v002-x86_64-linux ] && echo "rss_v002 `$(/usr/bin/time -f %M ./hello-v002-x86_64-linux 2>&1 >/dev/null)"
echo "rss_v003 `$(/usr/bin/time -f %M ./hello-v003-x86_64-linux 2>&1 >/dev/null)"
echo "rss_primes `$(/usr/bin/time -f %M ./primes-v003-x86_64-linux 2>&1 >/dev/null)"
echo "rss_true `$(/usr/bin/time -f %M /bin/true 2>&1 >/dev/null)"
echo "out_primes `$(./primes-v003-x86_64-linux)"
echo "out_fib `$(./fib-v003-x86_64-linux)"
for i in 1 2 3; do echo "cpu_primes_`$i `$(once ./primes-v003-x86_64-linux)"; done
for i in 1 2 3; do echo "cpu_fib_`$i `$(once ./fib-v003-x86_64-linux)"; done
"@
    [System.IO.File]::WriteAllText((Join-Path $out "linux.sh"), ($sh -replace "`r`n", "`n"))
    $lines = wsl.exe -d $Distro -- bash "$wslOut/linux.sh"
    $kv = @{}
    foreach ($l in $lines) { $p = "$l" -split ' ', 2; if ($p.Count -eq 2) { $kv[$p[0]] = $p[1] } }
    $lx.Add("| Measurement (Linux x86_64, WSL 2) | Value |")
    $lx.Add("| --- | ---: |")
    if ($kv['start_v002']) { $lx.Add("| hello v0.0.2 mean start + exit ($Runs runs, ms) | $($kv['start_v002']) |") }
    $lx.Add("| hello v0.0.3 mean start + exit ($Runs runs, ms) | $($kv['start_v003']) |")
    $lx.Add("| /bin/true mean start + exit (reference, ms) | $($kv['start_true']) |")
    if ($kv['rss_v002']) { $lx.Add("| hello v0.0.2 max RSS (KB) | $($kv['rss_v002']) |") }
    $lx.Add("| hello v0.0.3 max RSS (KB) | $($kv['rss_v003']) |")
    $lx.Add("| primes v0.0.3 max RSS (KB) | $($kv['rss_primes']) |")
    $lx.Add("| /bin/true max RSS (reference, KB) | $($kv['rss_true']) |")
    $lx.Add("| primes output / fib(35) output | $($kv['out_primes']) / $($kv['out_fib']) |")
    $lx.Add("| primes run time, 3 runs (ms) | $($kv['cpu_primes_1']), $($kv['cpu_primes_2']), $($kv['cpu_primes_3']) |")
    $lx.Add("| fib(35) run time, 3 runs (ms) | $($kv['cpu_fib_1']), $($kv['cpu_fib_2']), $($kv['cpu_fib_3']) |")
}

$cpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim()
$report = @(
    "# runX benchmark",
    "",
    "- Date: $(Get-Date -Format 'yyyy-MM-dd HH:mm')",
    "- CPU: $cpuName",
    "- New compiler: $newVersion; old compiler: $oldVersion",
    "- Rust: $((& rustc --version) -join ' ')",
    "- All runX programs built with ``-O 2``; *size-tuned Rust: ``-C opt-level=z -C panic=abort -C codegen-units=1 -C lto=fat -C strip=symbols``",
    "",
    "## Executable size (bytes, x86_64-windows)", "", $sz, "",
    "## runX v0.0.3 executable size per target (bytes)", "", $xs, "",
    "## Compile time (Windows x86_64, mean of $CompileRuns runs)", "", $ct, "",
    "## Start-up and memory (Windows x86_64)", "", $st, "",
    "## CPU-bound programs (Windows x86_64, $CpuRuns runs each)", "", $cpu, "",
    "## Linux x86_64 (WSL 2)", "", $lx, ""
) | ForEach-Object { $_ }
$report | Out-File -Encoding utf8 (Join-Path $out "benchmark.md")
$report | Write-Host
