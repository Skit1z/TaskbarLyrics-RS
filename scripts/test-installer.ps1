[CmdletBinding()]
param([string]$NsisCompiler = 'C:\Program Files (x86)\NSIS\makensis.exe')
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$testRoot = Join-Path $repo ('target\installer-smoke-' + [Guid]::NewGuid().ToString('N'))
$payload = Join-Path $testRoot 'payload'
New-Item -ItemType Directory -Path $payload -Force | Out-Null
& (Join-Path $PSScriptRoot 'build-installer-controls.ps1')
$stub = '#![windows_subsystem="windows"] fn main() { let exe = std::env::current_exe().unwrap(); std::fs::write(exe.with_extension("launched"), b"started").unwrap(); }'
[IO.File]::WriteAllText((Join-Path $testRoot 'stub.rs'), $stub)
& rustc (Join-Path $testRoot 'stub.rs') -o (Join-Path $payload 'taskbar-lyrics-rs.exe')
if ($LASTEXITCODE -ne 0) { throw 'Launch stub compilation failed.' }
$source = [IO.File]::ReadAllText((Join-Path $repo 'installer\taskbar-lyrics-rs.nsi'))
if ($source.Contains('hBtnClose') -or $source.Contains('OnCloseClick')) { throw 'The redundant finish-page Close button is still present.' }
# Replace only the installation section: no program files, process termination or registry writes occur.
$source = [regex]::Replace($source, '(?s)Section "Main".*?SectionEnd', 'Section "Main"' + "`n" + '  Sleep 25' + "`n" + 'SectionEnd')
$source = $source.Replace('Function .onInit', 'Function .onInit' + "`n" + '  StrCpy $INSTDIR "' + $payload + '"')
$source = $source.Replace('  nsDialogs::Show', '  nsDialogs::CreateTimer ExerciseFlow 150' + "`n" + '  nsDialogs::Show')
foreach ($mode in @('launch','close')) {
    $function = @'
Function ExerciseFlow
  nsDialogs::KillTimer ExerciseFlow
  ${If} $InstallFinished != 1
    Push $hBtnInstall
    Call OnInstallClick
    Return
  ${EndIf}
  System::Call 'user32::GetSystemMenu(p $HWNDPARENT, i 0) p.r0'
  System::Call 'user32::GetMenuState(p r0, i 0xF060, i 0) i.r1'
  IntOp $1 $1 & 3
  ${If} $1 != 0
    SetErrorLevel 3
    Quit
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 2
  System::Call 'user32::IsWindowEnabled(p r0) i.r1'
  ${If} $1 != 1
    SetErrorLevel 4
    Quit
  ${EndIf}
  FileOpen $9 "$EXEDIR\finish-ready.txt" w
  FileWrite $9 "native close enabled"
  FileClose $9
  SetErrorLevel 0
  __ACTION__
FunctionEnd
'@
    $action = if ($mode -eq 'launch') { 'Push $hBtnLaunch' + "`n" + '  Call OnLaunchClick' } else { 'SendMessage $HWNDPARENT ${WM_CLOSE} 0 0' }
    $script = Join-Path $testRoot "$mode.nsi"
    [IO.File]::WriteAllText($script, $source + "`n" + $function.Replace('__ACTION__', $action))
    $executable = Join-Path $testRoot "$mode.exe"
    & $NsisCompiler /INPUTCHARSET UTF8 /V1 /DAppVersion=0.3.6 "/DControlsPluginDir=$repo\target\installer-controls" "/DPayloadDir=$payload" "/DIconPath=$repo\assets\player-icons\app-icon.ico" "/DOutFile=$executable" $script
    if ($LASTEXITCODE -ne 0) { throw "NSIS $mode build failed." }
    $process = Start-Process -FilePath $executable -PassThru -WindowStyle Hidden
    if (-not $process.WaitForExit(15000)) {
        Stop-Process -Id $process.Id -Force
        throw "Installer $mode flow did not exit."
    }
    if ($process.ExitCode -ne 0) { throw "Installer $mode flow failed: $($process.ExitCode)" }
    if (-not (Test-Path (Join-Path $testRoot 'finish-ready.txt'))) { throw 'Finish page did not complete its checks.' }
    Write-Host "Passed: installation transition, native title-bar close enabled, $mode exit"
}
$marker = Join-Path $payload 'taskbar-lyrics-rs.launched'
$deadline = [DateTime]::UtcNow.AddSeconds(3)
while (-not (Test-Path $marker) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 50 }
if (-not (Test-Path $marker)) { throw 'Launch callback did not start the stub application.' }
Write-Host "Passed: Launch starts the application and closes the installer. Evidence: $testRoot"
