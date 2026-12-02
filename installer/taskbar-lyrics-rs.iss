; taskbar-lyrics-rs Inno Setup 脚本
; 由 scripts/publish-release.ps1 传入 /DAppVersion=x.y.z /DPayloadDir=<staging package>
#ifndef AppVersion
  #error AppVersion must be supplied by publish-release.ps1
#endif
#ifndef PayloadDir
  #error PayloadDir must be supplied by publish-release.ps1
#endif

#ifndef OutputSuffix
  #define OutputSuffix ""
#endif

#define MyAppName "TaskbarLyrics RS"
#define MyExe "taskbar-lyrics-rs.exe"

[Setup]
AppId={{B6E2A510-6F0C-4A2D-9C3E-7D1F5A94B820}}
AppName={#MyAppName}
AppVersion={#AppVersion}
AppPublisher=TaskbarLyrics RS
AppPublisherURL=https://github.com/Skit1z/TaskbarLyrics-RS
AppSupportURL=https://github.com/Skit1z/TaskbarLyrics-RS/issues
AppUpdatesURL=https://github.com/Skit1z/TaskbarLyrics-RS/releases/latest
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
; 始终显示安装路径选择页（即使已安装旧版本，仍允许修改安装目录）
DisableDirPage=no
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
CloseApplications=yes
CloseApplicationsFilter=*.exe
UninstallDisplayIcon={app}\{#MyExe}
VersionInfoVersion={#AppVersion}
OutputBaseFilename=taskbar-lyrics-rs-{#AppVersion}{#OutputSuffix}-Setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
; 语言文件随仓库提供，避免依赖 Inno Setup 安装目录里是否自带该翻译。
Name: "zhcn"; MessagesFile: "Languages\ChineseSimplified.isl"

[CustomMessages]
en.CloseTaskbarLyricsRS=Unable to close running TaskbarLyrics RS automatically. Please quit it from the tray and try again.
zhcn.CloseTaskbarLyricsRS=无法自动关闭正在运行的 TaskbarLyrics RS，请从系统托盘手动退出后重试。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; 发布包顶层即 release exe + assets（演示动画 + 可选字体资产）
Source: "{#PayloadDir}\{#MyExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\assets\demos\*"; DestDir: "{app}\assets\demos"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "{#PayloadDir}\assets\fonts\*"; DestDir: "{app}\assets\fonts"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "{#PayloadDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{userprograms}\{#MyAppName}"; Filename: "{app}\{#MyExe}"; WorkingDir: "{app}"
Name: "{userdesktop}\{#MyAppName}"; Filename: "{app}\{#MyExe}"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyExe}"; Description: "{cm:LaunchProgram,{#MyAppName}}"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent

[Code]
const
  InvalidHandle = -1;
  ReadWriteAccess = $C0000000;
  OpenAlways = 4;
  NormalFile = $80;

var
  InstanceLock: THandle;

function CreateFileForLock(FileName: String; Access, ShareMode, Security, CreationMode, Attributes: Cardinal;
  Template: THandle): THandle; external 'CreateFileW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean; external 'CloseHandle@kernel32.dll stdcall';

{ 与应用单实例锁保持同一路径（%LOCALAPPDATA%\TaskbarLyrics-RS\TaskbarLyrics.lock），避免替换正在运行的 exe。 }
function AcquireInstanceLock: Boolean;
var
  Directory: String;
begin
  Result := True;
  if InstanceLock <> 0 then Exit;
  Directory := ExpandConstant('{localappdata}\TaskbarLyrics-RS');
  if ForceDirectories(Directory) then
    InstanceLock := CreateFileForLock(AddBackslash(Directory) + 'TaskbarLyrics.lock',
      ReadWriteAccess, 0, 0, OpenAlways, NormalFile, 0);
  if InstanceLock = InvalidHandle then InstanceLock := 0;
  Result := InstanceLock <> 0;
end;

procedure ReleaseInstanceLock;
begin
  if InstanceLock <> 0 then
  begin
    CloseHandle(InstanceLock);
    InstanceLock := 0;
  end;
end;

{ 检测到旧版本/当前实例仍在运行时，先尝试友好关闭，再强制结束并等待文件句柄释放。 }
function EnsureTaskbarLyricsClosed: Boolean;
var
  ResultCode: Integer;
  Attempt: Integer;
begin
  { 先请求正常退出（无论是否持有同一锁文件，都能覆盖旧版本进程），避免托盘残留图标 }
  if Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM {#MyExe}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode)
    and (ResultCode = 0) then
  begin
    for Attempt := 1 to 10 do
    begin
      Sleep(150);
      if Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM {#MyExe}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode)
        and (ResultCode <> 0) then
        Break;
    end;
    { 仍未退出则强制结束进程树 }
    if ResultCode = 0 then
    begin
      Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM {#MyExe}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
      Sleep(300);
    end;
  end;

  for Attempt := 1 to 20 do
  begin
    if AcquireInstanceLock then
    begin
      Result := True;
      Exit;
    end;
    if Attempt = 5 then
      Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM {#MyExe}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(150);
  end;

  Result := False;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not EnsureTaskbarLyricsClosed then
    Result := CustomMessage('CloseTaskbarLyricsRS');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then ReleaseInstanceLock;
end;

procedure DeinitializeSetup;
begin
  ReleaseInstanceLock;
end;

function InitializeUninstall: Boolean;
begin
  Result := EnsureTaskbarLyricsClosed;
  if not Result then
    SuppressibleMsgBox(CustomMessage('CloseTaskbarLyricsRS'), mbError, MB_OK, IDOK);
end;

procedure DeinitializeUninstall;
begin
  ReleaseInstanceLock;
end;
