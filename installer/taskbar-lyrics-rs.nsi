; TaskbarLyrics RS - Argus-style modern single-page NSIS installer
; Invoked by scripts/publish-release.ps1:
;   makensis /DAppVersion=x.y.z /DPayloadDir=... /DIconPath=... /DOutFile=... installer/taskbar-lyrics-rs.nsi

Unicode True
ManifestDPIAware true
SetCompressor /SOLID lzma
SetCompressorDictSize 32

!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!include "WinMessages.nsh"
!include "FileFunc.nsh"

!ifndef AppVersion
  !error "AppVersion must be defined via /DAppVersion=x.y.z"
!endif
!ifndef PayloadDir
  !error "PayloadDir must be defined via /DPayloadDir=..."
!endif
!ifndef IconPath
  !error "IconPath must be defined via /DIconPath=..."
!endif
!ifndef OutFile
  !error "OutFile must be defined via /DOutFile=..."
!endif

!define APP_NAME "TaskbarLyrics RS"
!define APP_EXE "taskbar-lyrics-rs.exe"
!define APP_PUBLISHER "TaskbarLyrics RS"
!define APP_URL "https://github.com/Skit1z/TaskbarLyrics-RS"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\TaskbarLyricsRS"

Name "${APP_NAME} 安装"
Caption "${APP_NAME} 安装"
UninstallCaption "${APP_NAME} 卸载"
OutFile "${OutFile}"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel user
BrandingText " "
Icon "${IconPath}"
UninstallIcon "${IconPath}"
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${AppVersion}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "FileDescription" "${APP_NAME} Installer"
VIAddVersionKey "FileVersion" "${AppVersion}"
VIAddVersionKey "ProductVersion" "${AppVersion}"

; Theme colors (Argus-inspired Light & Dark palettes)
!define LIGHT_BG     0xF3F3F3
!define LIGHT_INK    0x1B1C22
!define LIGHT_INK2   0x5B5F6D
!define LIGHT_INK3   0x7A7E8F
!define LIGHT_ACCENT 0x0067C0

!define DARK_BG      0x1C1D24
!define DARK_INK     0xF1F2F6
!define DARK_INK2    0xA9ADBB
!define DARK_INK3    0x7A7E8F
!define DARK_ACCENT  0x4CC2FF

!define /ifndef SS_CENTER    0x00000001
!define /ifndef SS_ICON      0x00000003
!define /ifndef SS_NOTIFY    0x00000100
!define /ifndef SS_NOPREFIX  0x00000080
!define /ifndef SS_PATHELLIPSIS 0x00008000
!define /ifndef STM_SETIMAGE 0x0172
!define /ifndef IMAGE_ICON   1
!define /ifndef LR_LOADFROMFILE 0x0010
!define /ifndef DWMWA_USE_IMMERSIVE_DARK_MODE 20

Var IsDark
Var InstalledVer
Var Dialog
Var hFontTitle
Var hFontSub
Var hFontMeta
Var hFontBtn
Var hFontSmall
Var hIconImg
Var hPathLabel
Var hBtnInstall
Var hBtnChange
Var hBtnLaunch

; Custom 3-page modern flow (no legacy MUI wizard chrome)
Page custom InstallPageCreate InstallPageLeave
Page instfiles "" InstFilesShow
Page custom FinishPageCreate

UninstPage uninstConfirm
UninstPage instfiles

Function DetectTheme
  StrCpy $IsDark 0
  ReadRegDWORD $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "AppsUseLightTheme"
  ${If} ${Errors}
    ClearErrors
  ${ElseIf} $0 == 0
    StrCpy $IsDark 1
  ${EndIf}
FunctionEnd

Function ApplyDarkTitleBar
  ${If} $IsDark == 1
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_USE_IMMERSIVE_DARK_MODE}, *i 1, i 4)'
  ${EndIf}
FunctionEnd

Function PaintControl
  ; Stack: role (0=bg/ink, 1=ink2, 2=ink3, 3=accent), hwnd
  Pop $R0 ; hwnd
  Pop $R1 ; role
  ${If} $IsDark == 1
    ${If} $R1 == 0
      SetCtlColors $R0 ${DARK_INK} ${DARK_BG}
    ${ElseIf} $R1 == 1
      SetCtlColors $R0 ${DARK_INK2} ${DARK_BG}
    ${ElseIf} $R1 == 2
      SetCtlColors $R0 ${DARK_INK3} ${DARK_BG}
    ${Else}
      SetCtlColors $R0 ${DARK_ACCENT} ${DARK_BG}
    ${EndIf}
  ${Else}
    ${If} $R1 == 0
      SetCtlColors $R0 ${LIGHT_INK} ${LIGHT_BG}
    ${ElseIf} $R1 == 1
      SetCtlColors $R0 ${LIGHT_INK2} ${LIGHT_BG}
    ${ElseIf} $R1 == 2
      SetCtlColors $R0 ${LIGHT_INK3} ${LIGHT_BG}
    ${Else}
      SetCtlColors $R0 ${LIGHT_ACCENT} ${LIGHT_BG}
    ${EndIf}
  ${EndIf}
FunctionEnd

Function ExpandDialogToParent
  ; Expand the nsDialogs inner page (1018) to cover the full $HWNDPARENT client area
  ; so controls below y=130u (button + install path row) are never clipped by the
  ; legacy Back/Next/Cancel footer bar.
  System::Call '*(i 0, i 0, i 0, i 0) p.r1'
  System::Call 'user32::GetClientRect(p $HWNDPARENT, p r1)'
  System::Call '*$1(i, i, i .r2, i .r3)'
  System::Free $1
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i r2, i r3, i 0x0014)'
FunctionEnd

Function HideLegacyChrome
  ; Hide default Back / Next / Cancel buttons and divider lines for clean single-page look
  GetDlgItem $0 $HWNDPARENT 1    ; Next/Install
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 2    ; Cancel
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 3    ; Back
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1028 ; Branding
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1256 ; Branding2
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1035 ; Bottom divider
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1036 ; Top divider
  ShowWindow $0 ${SW_HIDE}
  ${If} $IsDark == 1
    SetCtlColors $HWNDPARENT ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $HWNDPARENT ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}
FunctionEnd

Function .onInit
  Call DetectTheme
  ReadRegStr $InstalledVer HKCU "${UNINST_KEY}" "DisplayVersion"
  InitPluginsDir
  File "/oname=$PLUGINSDIR\app.ico" "${IconPath}"
  CreateFont $hFontTitle "Microsoft YaHei UI" 22 700
  CreateFont $hFontSub   "Microsoft YaHei UI" 10 400
  CreateFont $hFontMeta  "Microsoft YaHei UI" 9  400
  CreateFont $hFontBtn   "Microsoft YaHei UI" 11 700
  CreateFont $hFontSmall "Microsoft YaHei UI" 9  400
FunctionEnd

Function .onGUIInit
  Call ApplyDarkTitleBar
  Call HideLegacyChrome
FunctionEnd

Function InstallPageCreate
  Call HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  Call ExpandDialogToParent

  ${If} $IsDark == 1
    SetCtlColors $Dialog ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $Dialog ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}

  ; Centered 48x48 app icon
  ${NSD_CreateIcon} 135u 14u 36u 36u ""
  Pop $hIconImg
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i ${IMAGE_ICON}, i 64, i 64, i ${LR_LOADFROMFILE}) p.r0'
  ${If} $0 != 0
    SendMessage $hIconImg ${STM_SETIMAGE} ${IMAGE_ICON} $0
  ${EndIf}

  ; Centered title
  ${NSD_CreateLabel} 16u 58u 274u 24u "${APP_NAME}"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call PaintControl

  ; Centered subtitle
  ${NSD_CreateLabel} 16u 84u 274u 16u "简洁、原生、低占用的 Windows 任务栏歌词"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call PaintControl

  ; Centered version / installed status + primary button label
  ${If} $InstalledVer == ""
    StrCpy $1 "版本 ${AppVersion}"
    StrCpy $2 "立即安装"
  ${ElseIf} $InstalledVer == "${AppVersion}"
    StrCpy $1 "已安装版本 $InstalledVer，重新安装可更新或修复程序文件"
    StrCpy $2 "重新安装"
  ${Else}
    StrCpy $1 "已安装版本 $InstalledVer，即将更新至 ${AppVersion}"
    StrCpy $2 "立即更新"
  ${EndIf}

  ${NSD_CreateLabel} 16u 104u 274u 14u "$1"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontMeta 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 2
  Push $0
  Call PaintControl

  ; Centered primary Install / Upgrade / Reinstall button
  ${NSD_CreateButton} 95u 126u 116u 24u "$2"
  Pop $hBtnInstall
  SendMessage $hBtnInstall ${WM_SETFONT} $hFontBtn 0
  ${NSD_OnClick} $hBtnInstall OnInstallClick

  ; Bottom row: Install location + Change link
  ${NSD_CreateLabel} 14u 168u 232u 14u "安装位置: $INSTDIR"
  Pop $hPathLabel
  SendMessage $hPathLabel ${WM_SETFONT} $hFontSmall 0
  System::Call 'user32::SetWindowLongW(p $hPathLabel, i -16, i 0x50008180)'
  Push 2
  Push $hPathLabel
  Call PaintControl

  ${NSD_CreateLabel} 252u 168u 40u 14u "更改"
  Pop $hBtnChange
  SendMessage $hBtnChange ${WM_SETFONT} $hFontSmall 0
  System::Call 'user32::SetWindowLongW(p $hBtnChange, i -16, i 0x50000182)'
  Push 3
  Push $hBtnChange
  Call PaintControl
  ${NSD_OnClick} $hBtnChange OnChangeDirClick

  nsDialogs::Show
FunctionEnd

Function OnInstallClick
  ; Trigger NSIS Next button to proceed to instfiles
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 $0
FunctionEnd

Function OnChangeDirClick
  nsDialogs::SelectFolderDialog "选择 ${APP_NAME} 安装位置" "$INSTDIR"
  Pop $0
  ${If} $0 != "error"
  ${AndIf} $0 != ""
    StrCpy $INSTDIR $0
    ${NSD_SetText} $hPathLabel "安装位置: $INSTDIR"
  ${EndIf}
FunctionEnd

Function InstallPageLeave
FunctionEnd

Function InstFilesShow
  Call HideLegacyChrome
FunctionEnd

Function FinishPageCreate
  Call HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  Call ExpandDialogToParent

  ${If} $IsDark == 1
    SetCtlColors $Dialog ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $Dialog ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}

  ; Centered icon
  ${NSD_CreateIcon} 135u 22u 36u 36u ""
  Pop $hIconImg
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i ${IMAGE_ICON}, i 64, i 64, i ${LR_LOADFROMFILE}) p.r0'
  ${If} $0 != 0
    SendMessage $hIconImg ${STM_SETIMAGE} ${IMAGE_ICON} $0
  ${EndIf}

  ; Title
  ${NSD_CreateLabel} 16u 68u 274u 24u "安装完成"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call PaintControl

  ; Subtitle
  ${NSD_CreateLabel} 16u 96u 274u 16u "${APP_NAME} ${AppVersion} 已就绪"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call PaintControl

  ; Launch button
  ${NSD_CreateButton} 95u 126u 116u 24u "立即启动"
  Pop $hBtnLaunch
  SendMessage $hBtnLaunch ${WM_SETFONT} $hFontBtn 0
  ${NSD_OnClick} $hBtnLaunch OnLaunchClick

  nsDialogs::Show
FunctionEnd

Function OnLaunchClick
  Exec '"$INSTDIR\${APP_EXE}"'
  SendMessage $HWNDPARENT ${WM_CLOSE} 0 0
FunctionEnd

Section "Main"
  ; Auto-close any running old instance before overwriting files
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
  Sleep 350

  SetOutPath "$INSTDIR"
  File "${PayloadDir}\${APP_EXE}"
  File /nonfatal "${PayloadDir}\README.md"
  File /nonfatal "${PayloadDir}\OFL.txt"

  ; External demo GIFs & optional fonts
  SetOutPath "$INSTDIR\assets\demos"
  File /nonfatal /r "${PayloadDir}\assets\demos\*.*"

  SetOutPath "$INSTDIR\assets\fonts"
  File /nonfatal /r "${PayloadDir}\assets\fonts\*.*"

  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Start Menu shortcut
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"

  ; Uninstall registry entry
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${AppVersion}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Uninstall"
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
  Sleep 350

  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\OFL.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\assets"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  DeleteRegKey HKCU "${UNINST_KEY}"
SectionEnd
