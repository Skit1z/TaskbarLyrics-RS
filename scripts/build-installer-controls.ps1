[CmdletBinding()]
param([string]$OutputDirectory = (Join-Path $PSScriptRoot '..\target\installer-controls'))
$ErrorActionPreference = 'Stop'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $installation) { throw 'The MSVC x86 build tools are required for installer controls.' }
$version = (Get-Content (Join-Path $installation 'VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt') -Raw).Trim()
$vc = Join-Path $installation "VC\Tools\MSVC\$version"
$sdk = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
$sdkVersion = Get-ChildItem (Join-Path $sdk 'Include') -Directory | Where-Object { Test-Path (Join-Path $_.FullName 'um\Windows.h') } | Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty Name
$bin = Join-Path $vc 'bin\Hostx64\x86'
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$out = (Resolve-Path $OutputDirectory).Path
$savedPath = $env:PATH; $savedInclude = $env:INCLUDE; $savedLib = $env:LIB
try {
    $env:PATH = "$bin;$env:PATH"
    $env:INCLUDE = "$(Join-Path $vc 'include');$(Join-Path $sdk "Include\$sdkVersion\ucrt");$(Join-Path $sdk "Include\$sdkVersion\shared");$(Join-Path $sdk "Include\$sdkVersion\um")"
    $env:LIB = "$(Join-Path $vc 'lib\x86');$(Join-Path $sdk "Lib\$sdkVersion\ucrt\x86");$(Join-Path $sdk "Lib\$sdkVersion\um\x86")"
    & (Join-Path $bin 'cl.exe') /nologo /LD /MT /O2 /W4 /DUNICODE /D_UNICODE (Join-Path $PSScriptRoot '..\installer\modern-controls.c') "/Fo$out\modern-controls.obj" /link /MACHINE:X86 "/DEF:$(Join-Path $PSScriptRoot '..\installer\modern-controls.def')" "/OUT:$out\ModernControls.dll" "/IMPLIB:$out\modern-controls.lib" user32.lib gdi32.lib comctl32.lib
    if ($LASTEXITCODE -ne 0) { throw 'Installer controls compilation failed.' }
} finally { $env:PATH = $savedPath; $env:INCLUDE = $savedInclude; $env:LIB = $savedLib }
