# runX 跨架構驗證腳本
# 用途：以 runxc 為全部 6 個目標產生產物，並在可行時實際執行。
#   - x86_64-windows：直接執行
#   - x86_64-linux  ：透過 WSL 原生執行
#   - aarch64-linux ：透過 WSL + qemu-aarch64 模擬執行（需提供 -Qemu 路徑）
#   - aarch64-windows / macOS：僅驗證能產生目的檔（及可連結者的執行檔）
#
# 用法：
#   cargo build --release
#   .\scripts\verify-cross.ps1 [-Qemu ~/runx-tools/qemu/ex/usr/bin/qemu-aarch64]

param(
    [string]$Runxc = "$PSScriptRoot\..\target\release\runxc.exe",
    [string]$Qemu = "",
    [string]$Distro = "Ubuntu"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$out = Join-Path $root "target\verify"
New-Item -ItemType Directory -Force $out | Out-Null
$examples = @("hello", "arith")
$targets = @("x86_64-windows", "aarch64-windows", "x86_64-linux", "aarch64-linux", "x86_64-macos", "aarch64-macos")

function Invoke-Runxc([string[]]$argv) {
    & $Runxc @argv
    if ($LASTEXITCODE -ne 0) { throw "runxc 失敗：$($argv -join ' ')" }
}

foreach ($ex in $examples) {
    $src = Join-Path $root "examples\$ex.rux"
    foreach ($t in $targets) {
        $obj = Join-Path $out "$ex-$t.o"
        Invoke-Runxc @($src, "--target", $t, "--emit", "obj", "-o", $obj)
        Write-Host ("[obj ] {0,-16} {1,-6} {2} bytes" -f $t, $ex, (Get-Item $obj).Length)
        if ($t -notlike "*-macos") {
            $exe = Join-Path $out "$ex-$t$(if ($t -like '*-windows') { '.exe' })"
            Invoke-Runxc @($src, "--target", $t, "-o", $exe)
            Write-Host ("[link] {0,-16} {1,-6} {2} bytes" -f $t, $ex, (Get-Item $exe).Length)
        }
    }

    # x86_64 Windows：實際執行（防毒掃描期間可能短暫拒絕存取，故重試）
    $winExe = Join-Path $out "$ex-x86_64-windows.exe"
    $o = $null
    for ($i = 0; $i -lt 120; $i++) {
        try {
            $o = & $winExe 2>$null
            if ($LASTEXITCODE -eq 0 -and $o) { break }
        } catch { }
        Start-Sleep -Milliseconds 500
    }
    Write-Host "[run ] x86_64-windows $ex =>`n$($o -join "`n")"
}

if (Get-Command wsl.exe -ErrorAction SilentlyContinue) {
    $wslOut = (wsl.exe -d $Distro -- wslpath -a ($out -replace '\\', '/')).Trim()
    foreach ($ex in $examples) {
        Write-Host "[run ] x86_64-linux $ex (WSL) =>"
        wsl.exe -d $Distro -- "$wslOut/$ex-x86_64-linux"
        if ($Qemu) {
            Write-Host "[run ] aarch64-linux $ex (qemu) =>"
            wsl.exe -d $Distro -- bash -c "$Qemu '$wslOut/$ex-aarch64-linux'"
        }
    }
}
