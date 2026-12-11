<#
.SYNOPSIS
    回收 target/ 下过期的构建指纹目录，控制中间产物膨胀。

.DESCRIPTION
    Cargo 每遇到一种构建配置组合（profile / rustflags / features / check/clippy/test 模式）
    就在 target/<profile>/build/<crate>/<hash>/ 新建一份产物，且从不回收旧目录。
    本项目 debug 构建曾累积 71 个 taskbar-lyrics-rs 指纹目录、每份含约 70MB exe + 550MB PDB，
    target/ 一度膨胀到 24GB 以上。

    本脚本按最后修改时间每个包保留最近的 -Keep 个指纹目录，其余删除。
    被删指纹若再次被需要，Cargo 会自动重建，只是多一次编译。
    incremental 缓存不在本脚本范围：请用 `ohmyrust clean --apply` 回收。

    默认仅预演（报告将删内容与可回收空间）；加 -Force 才真正删除。

.PARAMETER Keep
    每个包保留的最近指纹目录数，默认 3。

.PARAMETER Force
    真正删除；省略时仅报告。
#>
[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'Medium')]
param(
    [int]$Keep = 3,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'

if (Get-Process -Name cargo, rustc -ErrorAction SilentlyContinue) {
    throw '检测到 cargo/rustc 正在运行，请等待构建结束后再运行 GC（避免删到正在写入的产物）。'
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$targetRoot = Join-Path $root 'target'
if (-not (Test-Path -LiteralPath $targetRoot)) {
    Write-Host "target/ 不存在，无需清理：$targetRoot"
    return
}
$targetFull = [System.IO.Path]::GetFullPath($targetRoot).TrimEnd('\') + '\'

function Get-DirSizeBytes([string]$Path) {
    $sum = Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum
    if ($null -eq $sum.Sum) { return [int64]0 }
    return [int64]$sum.Sum
}

$beforeBytes = Get-DirSizeBytes $targetRoot
Write-Host ("target/ 当前总大小: {0:N2} GB（每个包保留最近 {1} 个指纹目录）" -f ($beforeBytes / 1GB), $Keep)
if (-not $Force) { Write-Host '预演模式：仅报告，加 -Force 才会真正删除。' }

# 收集各 profile 顶层符号链接（如 target/debug/*.exe）的目标目录，始终豁免、绝不删
$exemptDirs = New-Object System.Collections.Generic.List[string]
Get-ChildItem -LiteralPath $targetRoot -Directory | ForEach-Object {
    Get-ChildItem -LiteralPath $_.FullName -File -Force -ErrorAction SilentlyContinue | ForEach-Object {
        $linkTarget = $_.Target | Select-Object -First 1
        if ($linkTarget) {
            $resolved = if ([System.IO.Path]::IsPathRooted($linkTarget)) {
                [System.IO.Path]::GetFullPath($linkTarget)
            } else {
                [System.IO.Path]::GetFullPath((Join-Path $_.DirectoryName $linkTarget))
            }
            $exemptDirs.Add($resolved.TrimEnd('\') + '\')
        }
    }
}

$totalDirs = 0
$totalFreed = [int64]0
$rows = @()

# profile 目录特征：包含 build/ 子目录（自动跳过 installer-controls 等非构建目录）
$profileDirs = Get-ChildItem -LiteralPath $targetRoot -Directory | Where-Object {
    Test-Path -LiteralPath (Join-Path $_.FullName 'build')
}

foreach ($profileDir in $profileDirs) {
    $buildDir = Join-Path $profileDir.FullName 'build'
    foreach ($pkgDir in Get-ChildItem -LiteralPath $buildDir -Directory) {
        $hashDirs = Get-ChildItem -LiteralPath $pkgDir.FullName -Directory | Sort-Object LastWriteTime -Descending
        if ($hashDirs.Count -le $Keep) { continue }

        $stale = $hashDirs | Select-Object -Skip $Keep
        $pkgFreed = [int64]0
        $pkgDeleted = 0
        foreach ($dir in $stale) {
            $full = [System.IO.Path]::GetFullPath($dir.FullName).TrimEnd('\') + '\'
            if (-not $full.StartsWith($targetFull, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "安全检查失败：候选路径不在 target/ 内，已终止：$full"
            }
            $isExempt = $false
            foreach ($exempt in $exemptDirs) {
                if ($exempt.StartsWith($full, [System.StringComparison]::OrdinalIgnoreCase)) { $isExempt = $true; break }
            }
            if ($isExempt) {
                Write-Host "  豁免（顶层符号链接指向）: $($dir.FullName)"
                continue
            }
            $pkgFreed += Get-DirSizeBytes $dir.FullName
            if ($Force) {
                if ($PSCmdlet.ShouldProcess($dir.FullName, '删除过期指纹目录')) {
                    Remove-Item -LiteralPath $dir.FullName -Recurse -Force -ErrorAction Stop
                    $pkgDeleted++
                }
            } else {
                $pkgDeleted++
            }
        }
        if ($pkgDeleted -gt 0) {
            $totalDirs += $pkgDeleted
            $totalFreed += $pkgFreed
            $rows += [PSCustomObject]@{
                Profile = $profileDir.Name
                Package = $pkgDir.Name
                StaleDirs = $pkgDeleted
                FreedGB = [math]::Round($pkgFreed / 1GB, 2)
            }
        }
    }
}

if ($rows.Count -gt 0) {
    $rows | Sort-Object FreedGB -Descending | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
}
if ($Force) {
    $afterBytes = Get-DirSizeBytes $targetRoot
    Write-Host ("完成：删除 {0} 个过期指纹目录，释放约 {1:N2} GB；target/ 现为 {2:N2} GB（清理前 {3:N2} GB）。" -f $totalDirs, ($totalFreed / 1GB), ($afterBytes / 1GB), ($beforeBytes / 1GB))
} else {
    Write-Host ("预演完成：可删除 {0} 个过期指纹目录，约可释放 {1:N2} GB。确认无误后加 -Force 执行。" -f $totalDirs, ($totalFreed / 1GB))
}
Write-Host '提示：incremental 缓存用 `ohmyrust clean --apply` 回收；整目录清理可用 `cargo clean`。'
