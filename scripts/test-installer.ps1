[CmdletBinding()]
param([string]$NsisCompiler = 'C:\Program Files (x86)\NSIS\makensis.exe')
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$version = ([regex]::Match([IO.File]::ReadAllText((Join-Path $repo 'Cargo.toml')), '(?m)^version\s*=\s*"([^"]+)"')).Groups[1].Value
$runId = [Guid]::NewGuid().ToString('N')
$testRoot = Join-Path $repo "target\installer-flow-$runId"
$safeRoot = [IO.Path]::GetFullPath((Join-Path $repo 'target')).TrimEnd('\') + '\'
if (-not [IO.Path]::GetFullPath($testRoot).StartsWith($safeRoot,[StringComparison]::OrdinalIgnoreCase) -or
    (Split-Path -Leaf $testRoot) -notmatch '^installer-flow-[0-9a-f]{32}$') { throw 'Unsafe installer test directory' }
$payload = Join-Path $testRoot 'payload'
New-Item -ItemType Directory -Path $payload -Force | Out-Null
& (Join-Path $PSScriptRoot 'build-installer-controls.ps1')
if ($LASTEXITCODE -ne 0) { throw 'Native controls build failed' }
$stub = '#![windows_subsystem="windows"] fn main() { std::fs::write(std::env::current_exe().unwrap().with_extension("launched"), b"started").unwrap(); }'
[IO.File]::WriteAllText((Join-Path $testRoot 'stub.rs'), $stub)
& rustc (Join-Path $testRoot 'stub.rs') -o (Join-Path $payload 'taskbar-lyrics-rs.exe')
if ($LASTEXITCODE -ne 0) { throw 'Stub build failed' }
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic;
public static class InstallerProbe {
 public delegate bool Callback(IntPtr h,IntPtr p);
 [StructLayout(LayoutKind.Sequential)] public struct Rect { public int L,T,R,B; }
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string c,string t);
 [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr h,Callback c,IntPtr p);
 [DllImport("user32.dll")] public static extern bool EnumWindows(Callback c,IntPtr p);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h,StringBuilder b,int n);
 [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr h);
 [DllImport("user32.dll",EntryPoint="GetWindowLongPtrW")] public static extern IntPtr GetWindowStyle(IntPtr h,int index);
 [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h,out Rect r);
 [DllImport("user32.dll")] public static extern int GetDlgCtrlID(IntPtr h);
 [DllImport("user32.dll")] public static extern IntPtr GetParent(IntPtr h);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern IntPtr SendMessage(IntPtr h,uint m,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h,uint m,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h,IntPtr dc,uint flags);
 [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int command);
 [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h,IntPtr after,int x,int y,int w,int hgt,uint flags);
 [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
 [DllImport("user32.dll")] public static extern IntPtr GetSystemMenu(IntPtr h,bool revert);
 [DllImport("user32.dll")] public static extern uint GetMenuState(IntPtr h,uint item,uint flags);
 [DllImport("user32.dll")] public static extern bool RedrawWindow(IntPtr h,IntPtr rect,IntPtr region,uint flags);
 public static string Text(IntPtr h){var b=new StringBuilder(1024);GetWindowText(h,b,1024);return b.ToString();}
 public static IntPtr FindTitle(string title){IntPtr result=IntPtr.Zero;EnumWindows((h,p)=>{if(Text(h).StartsWith(title,StringComparison.Ordinal)){result=h;return false;}return true;},IntPtr.Zero);return result;}
 public static IntPtr Child(IntPtr h,string text){IntPtr found=IntPtr.Zero;EnumChildWindows(h,(c,p)=>{if(Text(c)==text){found=c;return false;}return true;},IntPtr.Zero);return found;}
 public static string[] Tree(IntPtr h){var rows=new List<string>();EnumChildWindows(h,(c,p)=>{Rect r;GetWindowRect(c,out r);rows.Add(GetDlgCtrlID(c)+"|"+Text(c)+"|"+r.L+","+r.T+","+r.R+","+r.B);return true;},IntPtr.Zero);return rows.ToArray();}
 public static void Click(IntPtr h){if(h==IntPtr.Zero)throw new Exception("Missing control");PostMessage(GetParent(h),0x111,(IntPtr)GetDlgCtrlID(h),h);}
}
"@
function Assert($condition, [string]$message) { if (-not $condition) { throw $message } }
function Wait-Page([string]$expected) {
 $deadline = [DateTime]::UtcNow.AddSeconds(12)
 do {
  try { $state = [IO.File]::ReadAllText($stateFile).Trim() }
  catch [IO.IOException] { $state = '' }
  if ($state -eq $expected) { return }
  Start-Sleep -Milliseconds 30
 } while ([DateTime]::UtcNow -lt $deadline)
 throw "Expected $expected; last page=$state"
}
function Window([bool]$uninstall = $false) {
 $caption = if ($uninstall) { "Uninstall Test $runId" } else { "Install Test $runId" }
 $deadline = [DateTime]::UtcNow.AddSeconds(2)
 do { $hwnd = [InstallerProbe]::FindTitle($caption); if ($hwnd -ne [IntPtr]::Zero) { return $hwnd }; Start-Sleep -Milliseconds 20 } while ([DateTime]::UtcNow -lt $deadline)
 throw "Window missing: $caption"
}
function Capture([string]$name,[bool]$uninstall = $false) {
 Start-Sleep -Milliseconds 120
  $hwnd = Window $uninstall
 if ($name -like '*progress') {
  $title = if ($uninstall) { '正在卸载 TaskbarLyrics RS…' } elseif ($name -eq 'update-progress') { '正在更新 TaskbarLyrics RS…' } else { '正在安装 TaskbarLyrics RS…' }
  $titleControl = [InstallerProbe]::Child($hwnd,$title)
  Assert ($titleControl -ne [IntPtr]::Zero) 'Progress heading missing'
  Assert (([InstallerProbe]::GetWindowStyle($titleControl,-16).ToInt64() -band 31) -eq 1) 'Progress heading is not centered'
 }
 # Keep scaled test windows off the desktop while retaining real native painting.
 [InstallerProbe]::SetWindowPos($hwnd,[IntPtr]::Zero,-32000,-32000,0,0,0x55) | Out-Null
 Assert ([InstallerProbe]::IsWindowVisible($hwnd)) 'Preview window is hidden'
 [InstallerProbe]::RedrawWindow($hwnd,[IntPtr]::Zero,[IntPtr]::Zero,0x185) | Out-Null
 Start-Sleep -Milliseconds 80
 $bounds = [InstallerProbe+Rect]::new(); [InstallerProbe]::GetWindowRect($hwnd,[ref]$bounds) | Out-Null
 $bitmap = [Drawing.Bitmap]::new($bounds.R-$bounds.L,$bounds.B-$bounds.T)
 $graphics = [Drawing.Graphics]::FromImage($bitmap); $dc = $graphics.GetHdc()
 try { Assert ([InstallerProbe]::PrintWindow($hwnd,$dc,2)) 'Window capture failed' } finally { $graphics.ReleaseHdc($dc); $graphics.Dispose() }
 try { $bitmap.Save((Join-Path $testRoot "$theme-$dpi-$name.png"),[Drawing.Imaging.ImageFormat]::Png) } finally { $bitmap.Dispose() }
 [IO.File]::WriteAllLines((Join-Path $testRoot "$theme-$dpi-$name.txt"),[InstallerProbe]::Tree($hwnd))
}
function Click([string]$text,[bool]$uninstall=$false) { [InstallerProbe]::Click([InstallerProbe]::Child((Window $uninstall),$text)) }
function Wait-CloseEnabled {
 $w = Window; $deadline = [DateTime]::UtcNow.AddSeconds(2)
 do { $menu = [InstallerProbe]::GetSystemMenu($w,$false); if (([InstallerProbe]::GetMenuState($menu,0xF060,0) -band 3) -eq 0) { return }; Start-Sleep -Milliseconds 20 } while ([DateTime]::UtcNow -lt $deadline)
 throw 'The completed installer did not enable title-bar close'
}
function Finish-Process($process,[switch]$Cancelled) { Assert ($process.WaitForExit(10000)) 'Test window did not exit'; Assert (($process.ExitCode -eq 0) -or ($Cancelled -and $process.ExitCode -eq 1)) "Test process failed: $($process.ExitCode)" }
$source = [IO.File]::ReadAllText((Join-Path $repo 'installer\taskbar-lyrics-rs.nsi'))
$regPath = "Software\TaskbarLyricsRS\InstallerTests\$runId"
# Files, shortcuts, settings and registry keys are all isolated from the real installation.
$source = $source.Replace('Software\Microsoft\Windows\CurrentVersion\Uninstall\TaskbarLyricsRS',$regPath).Replace('Software\Microsoft\Windows\CurrentVersion\Run',"$regPath\Run")
$source = $source.Replace('$DESKTOP',"$testRoot\desktop").Replace('$SMPROGRAMS',"$testRoot\menu")
$source = $source.Replace('$APPDATA\taskbar-lyrics-rs',"$testRoot\roaming").Replace('$LOCALAPPDATA\taskbar-lyrics-rs',"$testRoot\local")
$source = $source.Replace('Caption "${APP_NAME} 安装"',"Caption `"Install Test $runId`"").Replace('UninstallCaption "${APP_NAME} 卸载"',"UninstallCaption `"Uninstall Test $runId`"")
$source = $source.Replace('InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"',"InstallDir `"$testRoot\app with spaces`"")
$source = $source.Replace('Section "Main"','Section "Main"' + "`n" + '  DetailPrint "正在准备程序文件…"' + "`n" + '  Sleep 900')
$source = $source.Replace('Section "Uninstall"','Section "Uninstall"' + "`n" + '  DetailPrint "正在移除程序文件…"' + "`n" + '  Sleep 900')
$stateFile = Join-Path $testRoot 'page.txt'
$writeState = '  FileOpen $9 "' + $stateFile + '" w' + "`n" + '  FileWrite $9 "$PageName"' + "`n" + '  FileClose $9'
$source = $source.Replace('  nsDialogs::Show',$writeState + "`n" + '  nsDialogs::Show')
$source = [regex]::Replace($source,'(?m)^(\s*ModernControls::ProgressPage[^\r\n]*)','$1' + "`n" + $writeState)
$processes = @()
try {
 foreach ($variant in @(@('light',96),@('dark',144))) {
  $theme = $variant[0]; $dpi = [int]$variant[1]; $dark = if ($theme -eq 'dark') { 1 } else { 0 }
  $variantSource = [regex]::Replace($source,'(?ms)(Function (?:un\.)?DetectTheme\r?\n.*?)(^FunctionEnd)','$1' + "  StrCpy `$IsDark $dark`n" + '$2')
  $variantSource = $variantSource.Replace('  Push 500',"  StrCpy `$Dpi $dpi`n  Push 500")
  $script = Join-Path $testRoot "$theme.nsi"; [IO.File]::WriteAllText($script,$variantSource)
  $setup = Join-Path $testRoot "$theme-Setup.exe"
  & $NsisCompiler /INPUTCHARSET UTF8 /V1 "/DAppVersion=$version" "/DControlsPluginDir=$repo\target\installer-controls" "/DPayloadDir=$payload" "/DIconPath=$repo\assets\player-icons\app-icon.ico" "/DOutFile=$setup" $script
  Assert ($LASTEXITCODE -eq 0) 'NSIS test build failed'
  $installRoot = Join-Path $testRoot 'app with spaces'; $marker = Join-Path $installRoot 'taskbar-lyrics-rs.launched'; $registry = "HKCU:\$regPath"
  Remove-Item -LiteralPath $marker -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path "$testRoot\desktop","$testRoot\menu","$testRoot\roaming","$testRoot\local" -Force | Out-Null
  [IO.File]::WriteAllText("$testRoot\roaming\keep.txt",'user setting'); [IO.File]::WriteAllText("$testRoot\local\keep.txt",'user cache')
  Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue
  $process = Start-Process $setup -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page main; Capture main
  Assert ([InstallerProbe]::Child((Window),'立即安装') -ne [IntPtr]::Zero) 'Fresh install action missing'
  Click '立即安装'; Wait-Page progress; Capture progress
  Wait-Page finish; Capture finish
  Click '创建桌面快捷方式'; Start-Sleep -Milliseconds 80; Click '关闭'; Finish-Process $process
  Assert (-not (Test-Path $marker)) 'Close unexpectedly launched the app'
  Assert (-not (Test-Path "$testRoot\desktop\TaskbarLyrics RS.lnk")) 'Unchecked shortcut was created'
  Assert (Test-Path "$installRoot\Uninstall.exe") 'Uninstaller was not generated'
  Remove-Item $stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $setup -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page main
  Assert ([InstallerProbe]::Child((Window),'重新安装') -ne [IntPtr]::Zero) 'Reinstall action missing'
  Assert ([InstallerProbe]::Child((Window),'更改') -eq [IntPtr]::Zero) 'Installed path can unexpectedly change'
  Click '重新安装'; Wait-Page finish; Click '启动 TaskbarLyrics RS'; Finish-Process $process
  $deadline = [DateTime]::UtcNow.AddSeconds(3)
  while (-not (Test-Path $marker) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 30 }
  Assert (Test-Path $marker) 'Launch did not start the installed app'
  Assert (Test-Path "$testRoot\desktop\TaskbarLyrics RS.lnk") 'Checked shortcut missing'
  Remove-Item $marker,$stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $setup -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page main; Click '重新安装'; Wait-Page finish
  Wait-CloseEnabled
  [InstallerProbe]::PostMessage((Window),0x10,[IntPtr]::Zero,[IntPtr]::Zero) | Out-Null; Finish-Process $process
  Assert (-not (Test-Path $marker)) 'Title-bar close unexpectedly launched the app'
  Remove-Item $marker,$stateFile -ErrorAction SilentlyContinue
  $shortcutTime = (Get-Item "$testRoot\desktop\TaskbarLyrics RS.lnk").LastWriteTimeUtc
  $process = Start-Process $setup -ArgumentList "/P /UPDATE /R /D=$installRoot" -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page progress; Capture update-progress; Finish-Process $process
  Assert (Test-Path $marker) 'Passive update did not relaunch'
  Assert ((Get-Item "$testRoot\desktop\TaskbarLyrics RS.lnk").LastWriteTimeUtc -eq $shortcutTime) 'Passive update rewrote the shortcut'
  Assert (Test-Path "$testRoot\roaming\keep.txt") 'Update removed settings'
  Set-ItemProperty -LiteralPath $registry -Name DisplayVersion -Value '0.3.0'
  Remove-Item $marker,$stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $setup -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page main; Assert ([InstallerProbe]::Child((Window),'立即升级') -ne [IntPtr]::Zero) 'Upgrade action missing'
  Capture upgrade; Click '立即升级'; Wait-Page finish; Click '启动 TaskbarLyrics RS'; Finish-Process $process
  $deadline = [DateTime]::UtcNow.AddSeconds(3)
  while (-not (Test-Path $marker) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 30 }
  Assert (Test-Path $marker) 'Launch did not start the upgraded app'
  Assert (Test-Path "$testRoot\roaming\keep.txt") 'Manual upgrade removed settings'
  Set-ItemProperty -LiteralPath $registry -Name DisplayVersion -Value '99.0.0'
  Remove-Item $stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $setup -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page main; Assert (-not [InstallerProbe]::IsWindowEnabled([InstallerProbe]::Child((Window),'立即安装'))) 'Downgrade action is enabled'
  Capture downgrade; [InstallerProbe]::PostMessage((Window),0x10,[IntPtr]::Zero,[IntPtr]::Zero) | Out-Null; Finish-Process $process -Cancelled
  Set-ItemProperty -LiteralPath $registry -Name DisplayVersion -Value $version
  $runner = Join-Path $testRoot 'uninstall-runner.exe'; Copy-Item "$installRoot\Uninstall.exe" $runner -Force
  Remove-Item $stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $runner -ArgumentList "_?=$installRoot" -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page uninstall-confirm; Capture uninstall-confirm $true; Click '取消' $true; Finish-Process $process -Cancelled
  Assert (Test-Path "$installRoot\taskbar-lyrics-rs.exe") 'Cancel removed application files'
  Remove-Item $stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $runner -ArgumentList "_?=$installRoot" -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page uninstall-confirm; Click '卸载' $true; Wait-Page uninstall-progress; Capture uninstall-progress $true
  Wait-Page uninstall-done; Capture uninstall-done $true; Click '关闭' $true; Finish-Process $process
  Assert (-not (Test-Path "$installRoot\taskbar-lyrics-rs.exe")) 'Uninstall left the app executable'
  Assert (Test-Path "$testRoot\roaming\keep.txt") 'Default uninstall removed settings'
  Remove-Item $stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $setup -ArgumentList '/P' -PassThru -WindowStyle Hidden; $processes += $process; Finish-Process $process
  Copy-Item "$installRoot\Uninstall.exe" $runner -Force; Remove-Item $stateFile -ErrorAction SilentlyContinue
  $process = Start-Process $runner -ArgumentList "_?=$installRoot" -PassThru -WindowStyle Hidden; $processes += $process
  Wait-Page uninstall-confirm; Click '同时删除设置、歌词缓存与日志' $true; Start-Sleep -Milliseconds 80
  Click '卸载' $true; Wait-Page uninstall-done; Click '关闭' $true; Finish-Process $process
  Assert (-not (Test-Path "$testRoot\roaming\keep.txt")) 'Selected settings deletion was ignored'
  Assert (-not (Test-Path "$testRoot\local\keep.txt")) 'Selected cache deletion was ignored'
  Write-Host "Passed: $theme ${dpi}dpi — fresh/reinstall/update/downgrade, finish actions, uninstall cancel/preserve/delete"
 }
 Write-Host "Screenshots and evidence: $testRoot"
} finally {
 foreach ($process in $processes) { if (-not $process.HasExited) { Stop-Process -Id $process.Id -ErrorAction SilentlyContinue } }
 if ($regPath -match '^Software\\TaskbarLyricsRS\\InstallerTests\\[0-9a-f]{32}$') { Remove-Item -LiteralPath "HKCU:\$regPath" -Recurse -Force -ErrorAction SilentlyContinue }
}
