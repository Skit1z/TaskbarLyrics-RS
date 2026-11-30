[CmdletBinding()]
param(
    [string]$Version,
    [switch]$Force,
    [switch]$Installer,
    [string]$InnoSetupCompiler
)

# 发布 taskbar-lyrics-rs：构建 release → 汇总字体资产 → 打包 zip →
# 生成 manifest.json 与 .sha256 伴随文件 → （可选）构建 Inno Setup 安装器。
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $repoRoot "Cargo.toml"
$publishRoot = Join-Path $repoRoot "publish"
$installerScript = Join-Path $repoRoot "installer\taskbar-lyrics-rs.iss"

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = Read-Host "Release version (for example 1.2.0)"
}
$Version = $Version.Trim()
if ($Version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') {
    throw "Invalid version: $Version. Use x.y.z, for example 1.2.0."
}

$packageName = "taskbar-lyrics-rs-$Version"
$archiveName = "$packageName.zip"
$portableName = "$packageName-Portable.exe"
$installerName = "$packageName-Setup.exe"
$outputDirectory = Join-Path $publishRoot $packageName
$archivePath = Join-Path $publishRoot $archiveName
$portablePath = Join-Path $publishRoot $portableName
$sidecarPath = "$archivePath.sha256"
$manifestPath = Join-Path $publishRoot "manifest.json"
$installerPath = Join-Path $publishRoot $installerName
$buildInstaller = $Installer.IsPresent -or -not [string]::IsNullOrWhiteSpace($InnoSetupCompiler)

# 三种发布形态：ZIP 更新包（含清单）、单文件便携版 EXE、可选安装器。
$releaseTargets = @($outputDirectory, $archivePath, $portablePath, $sidecarPath, $manifestPath)
if ($buildInstaller) { $releaseTargets += $installerPath }
if (-not $Force -and ($releaseTargets | Where-Object { Test-Path -LiteralPath $_ })) {
    throw "Release artifacts for version $Version already exist. Use -Force to replace them."
}

if ($buildInstaller) {
    if ([string]::IsNullOrWhiteSpace($InnoSetupCompiler)) {
        $InnoSetupCompiler = (Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1).Source
        if (-not $InnoSetupCompiler) {
            $InnoSetupCompiler = @($env:ProgramFiles, ${env:ProgramFiles(x86)}) | Where-Object { $_ } |
                ForEach-Object { Join-Path $_ "Inno Setup 7\ISCC.exe" } |
                Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        }
    }
    if (-not $InnoSetupCompiler -or -not (Test-Path -LiteralPath $InnoSetupCompiler -PathType Leaf)) {
        throw "Inno Setup 7 ISCC.exe is required. Install it or specify -InnoSetupCompiler."
    }
    $InnoSetupCompiler = (Resolve-Path -LiteralPath $InnoSetupCompiler).ProviderPath
}

$stagingRoot = Join-Path ([IO.Path]::GetTempPath()) ("taskbar-lyrics-rs-release-" + [Guid]::NewGuid().ToString("N"))
$stagingPackage = Join-Path $stagingRoot $packageName
$stagingArchive = Join-Path $stagingRoot $archiveName
$stagingPortable = Join-Path $stagingRoot $portableName
$stagingSidecar = "$stagingArchive.sha256"
$stagingManifest = Join-Path $stagingRoot "manifest.json"
$stagingInstaller = Join-Path $stagingRoot $installerName

New-Item -ItemType Directory -Path $stagingPackage -Force | Out-Null

try {
    Write-Host "Building taskbar-lyrics-rs $Version (release)..." -ForegroundColor Cyan
    Push-Location $repoRoot
    try { & cargo build --release --locked } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed: $LASTEXITCODE" }

    $builtExecutable = Join-Path $repoRoot "target\release\taskbar-lyrics-rs.exe"
    if (-not (Test-Path -LiteralPath $builtExecutable -PathType Leaf)) {
        throw "Missing release executable: $builtExecutable"
    }
    Copy-Item -LiteralPath $builtExecutable -Destination (Join-Path $stagingPackage "taskbar-lyrics-rs.exe")
    # 便携版：单个 EXE 即可运行，字体与图标已内嵌，无需任何附带目录。
    Copy-Item -LiteralPath $builtExecutable -Destination $stagingPortable

    $fontsSource = Join-Path $repoRoot "assets\fonts"
    if (Test-Path -LiteralPath $fontsSource -PathType Container) {
        Copy-Item -LiteralPath $fontsSource -Destination (Join-Path $stagingPackage "assets\fonts") -Recurse -Force
    }
    $licenseSource = Join-Path $fontsSource "OFL.txt"
    if (Test-Path -LiteralPath $licenseSource -PathType Leaf) {
        Copy-Item -LiteralPath $licenseSource -Destination (Join-Path $stagingPackage "OFL.txt") -Force
    }
    $readmeSource = Join-Path $repoRoot "README.md"
    if (Test-Path -LiteralPath $readmeSource -PathType Leaf) {
        Copy-Item -LiteralPath $readmeSource -Destination (Join-Path $stagingPackage "README.md") -Force
    }

    # 每个 payload 文件的 SHA-256，随 manifest 一起发布，便于安装端做整包校验。
    $fileHashes = [ordered]@{}
    Get-ChildItem -LiteralPath $stagingPackage -Recurse -File | ForEach-Object {
        $relative = $_.FullName.Substring($stagingPackage.Length + 1).Replace('\', '/')
        $fileHashes[$relative] = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }

    Write-Host "Creating ZIP archive..." -ForegroundColor Cyan
    Compress-Archive -Path $stagingPackage -DestinationPath $stagingArchive -CompressionLevel Optimal
    $archiveHash = (Get-FileHash -LiteralPath $stagingArchive -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath $stagingSidecar -Value "sha256:$archiveHash  $archiveName" -Encoding UTF8

    $updates = [ordered]@{}
    if (Test-Path -LiteralPath $manifestPath -PathType Leaf) {
        try {
            $existing = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
            if ($existing.updates) {
                foreach ($property in $existing.updates.PSObject.Properties) {
                    $updates[$property.Name] = $property.Value
                }
            }
        } catch {
            Write-Warning "Existing manifest.json could not be read; it will be replaced."
        }
    }
    $entry = [ordered]@{
        version = $Version
        asset = $archiveName
        sha256 = "sha256:$archiveHash"
        files = $fileHashes
    }
    $updates[$archiveName] = $entry
    $manifest = [ordered]@{
        schema_version = 1
        product = "taskbar-lyrics-rs"
        version = $Version
        asset = $archiveName
        sha256 = "sha256:$archiveHash"
        files = $fileHashes
        updates = $updates
    }
    $manifest | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $stagingManifest -Encoding UTF8

    if ($buildInstaller) {
        Write-Host "Building the Windows installer..." -ForegroundColor Cyan
        & $InnoSetupCompiler "/DAppVersion=$Version" "/DPayloadDir=$stagingPackage" "/O$stagingRoot" $installerScript
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $stagingInstaller -PathType Leaf)) {
            throw "Installer build failed: $LASTEXITCODE. Expected $stagingInstaller."
        }
    }

    if ($Force) {
        $resolvedPublish = [IO.Path]::GetFullPath($publishRoot).TrimEnd('\') + '\'
        foreach ($target in $releaseTargets) {
            $resolvedTarget = [IO.Path]::GetFullPath($target)
            if (-not $resolvedTarget.StartsWith($resolvedPublish, [StringComparison]::OrdinalIgnoreCase)) {
                throw "Unsafe release replacement path: $resolvedTarget"
            }
        }
        foreach ($target in @($outputDirectory, $archivePath, $portablePath, $sidecarPath, $manifestPath)) {
            if (Test-Path -LiteralPath $target) { Remove-Item -LiteralPath $target -Recurse -Force }
        }
        if ($buildInstaller -and (Test-Path -LiteralPath $installerPath)) {
            Remove-Item -LiteralPath $installerPath -Force
        }
    }

    New-Item -ItemType Directory -Path $publishRoot -Force | Out-Null
    Move-Item -LiteralPath $stagingPackage -Destination $outputDirectory
    Move-Item -LiteralPath $stagingArchive -Destination $archivePath
    Move-Item -LiteralPath $stagingPortable -Destination $portablePath
    Move-Item -LiteralPath $stagingSidecar -Destination $sidecarPath
    Move-Item -LiteralPath $stagingManifest -Destination $manifestPath
    if ($buildInstaller) { Move-Item -LiteralPath $stagingInstaller -Destination $installerPath }

    # 发布版本号与源码版本保持一致（只改 [package] 下的第一个 version 字段）。
    $lines = [IO.File]::ReadAllLines($cargoToml)
    $inPackage = $false
    $changed = 0
    for ($i = 0; $i -lt $lines.Length; $i++) {
        if ($lines[$i] -match '^\s*\[package\]\s*$') { $inPackage = $true; continue }
        if ($inPackage -and $lines[$i] -match '^\s*\[') { break }
        if ($inPackage -and $lines[$i] -match '^(\s*version\s*=\s*)"[^"]*"(\s*)$') {
            $lines[$i] = $Matches[1] + '"' + $Version + '"' + $Matches[2]
            $changed++
            break
        }
    }
    if ($changed -ne 1) {
        throw "Expected exactly one version field in [package] of $cargoToml; source version was not updated."
    }
    [IO.File]::WriteAllLines($cargoToml, $lines, [Text.UTF8Encoding]::new($false))

    Write-Host "Release completed." -ForegroundColor Green
    Write-Host "Version: $Version"
    Write-Host "Directory: $outputDirectory"
    Write-Host "Archive: $archivePath"
    Write-Host "Portable: $portablePath"
    Write-Host "SHA256: $archiveHash"
    Write-Host "Manifest: $manifestPath"
    if ($buildInstaller) { Write-Host "Installer: $installerPath" }
    Write-Host "Cargo.toml version updated to $Version"
}
finally {
    if (Test-Path -LiteralPath $stagingRoot) {
        $resolvedStaging = [IO.Path]::GetFullPath($stagingRoot)
        $expectedCacheRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
        if (-not $resolvedStaging.StartsWith($expectedCacheRoot, [StringComparison]::OrdinalIgnoreCase) -or
            (Split-Path -Leaf $resolvedStaging) -notmatch '^taskbar-lyrics-rs-release-[0-9a-f]{32}$') {
            throw "Unsafe staging cleanup path: $resolvedStaging"
        }
        Remove-Item -LiteralPath $stagingRoot -Recurse -Force
    }
}
