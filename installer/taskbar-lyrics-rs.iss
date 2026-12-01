; taskbar-lyrics-rs Inno Setup 脚本
; 由 scripts/publish-release.ps1 传入 /DAppVersion=x.y.z /DPayloadDir=<staging package>
#ifndef AppVersion
  #error AppVersion must be supplied by publish-release.ps1
#endif
#ifndef PayloadDir
  #error PayloadDir must be supplied by publish-release.ps1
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
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
CloseApplications=no
UninstallDisplayIcon={app}\{#MyExe}
VersionInfoVersion={#AppVersion}
OutputBaseFilename=taskbar-lyrics-rs-{#AppVersion}-Setup
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
; 语言文件随仓库提供，避免依赖 Inno Setup 安装目录里是否自带该翻译。
Name: "zhcn"; MessagesFile: "Languages\ChineseSimplified.isl"

[CustomMessages]
en.CloseTaskbarLyricsRS=Quit TaskbarLyrics RS from the notification area before installing.
zhcn.CloseTaskbarLyricsRS=请先从托盘退出 TaskbarLyrics RS，然后继续安装。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; 发布包顶层即 release exe + assets 字体资产
Source: "{#PayloadDir}\{#MyExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\assets\fonts\*"; DestDir: "{app}\assets\fonts"; Flags: ignoreversion recursesubdirs createallsubdirs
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

{ 与应用、更新器共用每用户锁文件，避免替换正在运行的 exe。 }
function AcquireInstanceLock: Boolean;
var
  Directory: String;
begin
  Result := True;
  if InstanceLock <> 0 then Exit;
  Directory := ExpandConstant('{localappdata}\TaskbarLyrics');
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

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not AcquireInstanceLock then Result := CustomMessage('CloseTaskbarLyricsRS');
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
  Result := AcquireInstanceLock;
  if not Result then
    SuppressibleMsgBox(CustomMessage('CloseTaskbarLyricsRS'), mbError, MB_OK, IDOK);
end;

procedure DeinitializeUninstall;
begin
  ReleaseInstanceLock;
end;
