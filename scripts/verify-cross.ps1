# runX 跨架構驗證腳本（v0.0.3）
#
# 對 tests\cross\*.rux 中的每個程式：
#   1. 為 6 個目標產生目的檔；能連結的目標再連結成執行檔，並記錄大小與 SHA-256。
#   2. 在可行的環境實際執行，並與 <名稱>.out（標準輸出）及 <名稱>.code（結束碼）比對：
#        x86_64-windows ：本機執行
#        x86_64-linux   ：WSL 原生執行
#        aarch64-linux  ：WSL + qemu-aarch64 模擬執行（需提供 -Qemu）
#   3. 無法執行的目標（aarch64-windows、macOS）標記為「未驗證」。
# 檔名以 linux_ / windows_ 開頭的程式只在該作業系統上執行。
#
# 用法：
#   cargo build --release
#   .\scripts\verify-cross.ps1 -Qemu ~/runx-tools/qemu/ex/usr/bin/qemu-aarch64

param(
    [string]$Runxc = "$PSScriptRoot\..\target\release\runxc.exe",
    [string]$Qemu = "",
    [string]$Distro = "Ubuntu"
)

$ErrorActionPreference = "Continue"
$root = Resolve-Path "$PSScriptRoot\.."
$cases = Join-Path $root "tests\cross"
$out = Join-Path $root "target\verify"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $out | Out-Null
$targets = @("x86_64-windows", "aarch64-windows", "x86_64-linux", "aarch64-linux", "x86_64-macos", "aarch64-macos")
$results = New-Object System.Collections.Generic.List[object]
$hashes = New-Object System.Collections.Generic.List[string]

function Add-Result($case, $target, $stage, $status, $detail) {
    $results.Add([pscustomobject]@{ Case = $case; Target = $target; Stage = $stage; Status = $status; Detail = $detail })
}

function Test-Output($case, $target, [string]$actual, [int]$code) {
    $expected = (Get-Content -Raw -Encoding UTF8 (Join-Path $cases "$case.out")) -replace "`r`n", "`n"
    $expectedCode = [int](Get-Content (Join-Path $cases "$case.code"))
    $actual = $actual -replace "`r`n", "`n"
    if ($actual -eq $expected -and $code -eq $expectedCode) {
        Add-Result $case $target "run" "PASS" "exit=$code"
    } else {
        Add-Result $case $target "run" "FAIL" ("exit=$code (預期 $expectedCode)；輸出：" + ($actual -replace "`n", "\n"))
    }
}

# 以 UTF-8 讀取原生程式的標準輸出（不依賴主控台字碼頁）。
function Invoke-Native([string]$exe, [string[]]$argv) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $p = [System.Diagnostics.Process]::Start($psi)
    $stdout = $p.StandardOutput.ReadToEnd()
    $null = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    return @($stdout, $p.ExitCode)
}

$sources = Get-ChildItem $cases -Filter *.rux | Sort-Object Name
foreach ($src in $sources) {
    $case = $src.BaseName
    foreach ($t in $targets) {
        $obj = Join-Path $out "$case-$t.o"
        & $Runxc $src.FullName --target $t --emit obj -o $obj 2>$null
        if ($LASTEXITCODE -ne 0) { Add-Result $case $t "obj" "FAIL" "runxc 結束碼 $LASTEXITCODE"; continue }
        Add-Result $case $t "obj" "PASS" "$((Get-Item $obj).Length) bytes"
        if ($t -like "*-macos") { Add-Result $case $t "link" "UNVERIFIED" "需要 macOS SDK 與連結器"; continue }
        $exe = Join-Path $out "$case-$t$(if ($t -like '*-windows') { '.exe' })"
        & $Runxc $src.FullName --target $t -o $exe 2>$null
        if ($LASTEXITCODE -ne 0) { Add-Result $case $t "link" "FAIL" "runxc 結束碼 $LASTEXITCODE"; continue }
        $len = (Get-Item $exe).Length
        $sha = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
        $hashes.Add("$sha  $(Split-Path -Leaf $exe)")
        Add-Result $case $t "link" "PASS" "$len bytes"
    }

    # x86_64 Windows：本機執行（防毒掃描期間可能暫時拒絕存取，故有限次數重試）
    if ($case -notlike "linux_*") {
        $winExe = Join-Path $out "$case-x86_64-windows.exe"
        $r = $null
        for ($i = 0; $i -lt 60; $i++) {
            try { $r = Invoke-Native $winExe @(); break } catch { Start-Sleep -Milliseconds 500 }
        }
        if ($r) { Test-Output $case "x86_64-windows" $r[0] $r[1] } else { Add-Result $case "x86_64-windows" "run" "FAIL" "無法啟動（可能遭防毒軟體封鎖）" }
    }
    if ($case -notlike "windows_*") {
        Add-Result $case "aarch64-windows" "run" "UNVERIFIED" "沒有 ARM64 Windows 裝置"
    }
    foreach ($t in @("x86_64-macos", "aarch64-macos")) { Add-Result $case $t "run" "UNVERIFIED" "沒有 macOS 裝置" }
}

# Linux：透過 WSL（x86_64 原生）與 qemu-aarch64（ARM64 模擬）
if (Get-Command wsl.exe -ErrorAction SilentlyContinue) {
    $wslOut = (wsl.exe -d $Distro -- wslpath -a ($out -replace '\\', '/')).Trim()
    foreach ($src in $sources) {
        $case = $src.BaseName
        if ($case -like "windows_*") { continue }
        $runs = @(, @("x86_64-linux", ""))
        if ($Qemu) { $runs += , @("aarch64-linux", $Qemu) }
        foreach ($run in $runs) {
            $t = $run[0]
            $sh = Join-Path $out "run-$case-$t.sh"
            $body = "#!/bin/bash`n$($run[1]) '$wslOut/$case-$t' > '$wslOut/$case-$t.stdout' 2>/dev/null`necho `$? > '$wslOut/$case-$t.status'`n"
            [System.IO.File]::WriteAllText($sh, $body)

            wsl.exe -d $Distro -- bash "$wslOut/run-$case-$t.sh" 2>$null | Out-Null

            $stdout = Get-Content -Raw -Encoding UTF8 (Join-Path $out "$case-$t.stdout")
            if ($null -eq $stdout) { $stdout = "" }
            $status = [int](Get-Content (Join-Path $out "$case-$t.status"))
            Test-Output $case $t $stdout $status
        }
        if (-not $Qemu) { Add-Result $case "aarch64-linux" "run" "UNVERIFIED" "未提供 -Qemu" }
    }
} else {
    Write-Warning "找不到 WSL：Linux 產物未執行"
}

$hashes | Out-File -Encoding ascii (Join-Path $out "SHA256SUMS.txt")
$results | Sort-Object Case, Target, Stage | Format-Table -AutoSize -Wrap | Out-String -Width 220 | Write-Host
$fail = @($results | Where-Object Status -eq "FAIL").Count
$pass = @($results | Where-Object Status -eq "PASS").Count
$unv = @($results | Where-Object Status -eq "UNVERIFIED").Count
Write-Host "PASS $pass / FAIL $fail / UNVERIFIED $unv；SHA-256 紀錄：$(Join-Path $out 'SHA256SUMS.txt')"
if ($fail -gt 0) { exit 1 }
