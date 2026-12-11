; TaskbarLyrics RS - Argus-style modern single-page NSIS installer
; Invoked by scripts/publish-release.ps1:
;   makensis /INPUTCHARSET UTF8 /DAppVersion=x.y.z /DPayloadDir=... /DIconPath=... /DOutFile=... installer/taskbar-lyrics-rs.nsi

Unicode True
XPStyle on
ManifestDPIAwareness PerMonitorV2
SetCompressor /SOLID lzma
SetCompressorDictSize 32

!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!include "WinMessages.nsh"
!include "FileFunc.nsh"
!include "WordFunc.nsh"
!insertmacro VersionCompare
!ifndef ControlsPluginDir
  !define ControlsPluginDir "..\target\installer-controls"
!endif
!addplugindir /x86-unicode "${ControlsPluginDir}"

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
SubCaption 0 " "
SubCaption 1 " "
SubCaption 2 " "
SubCaption 3 " "
SubCaption 4 " "
UninstallCaption "${APP_NAME} 卸载"
UninstallSubCaption 0 " "
UninstallSubCaption 1 " "
UninstallSubCaption 2 " "
OutFile "${OutFile}"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel user
BrandingText " "
Icon "${IconPath}"
UninstallIcon "${IconPath}"
ShowInstDetails nevershow
ShowUninstDetails nevershow
AutoCloseWindow true

VIProductVersion "${AppVersion}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "FileDescription" "${APP_NAME} Installer"
VIAddVersionKey "FileVersion" "${AppVersion}"
VIAddVersionKey "ProductVersion" "${AppVersion}"
VIAddVersionKey "LegalCopyright" "TaskbarLyrics RS contributors"

; Theme colors (exact Argus Light & Dark palettes, matching DWMWA_CAPTION_COLOR)
!define LIGHT_BG        0xECEFF4
!define LIGHT_BG_BGR    0x00F4EFEC
!define LIGHT_INK       0x1B1C22
!define LIGHT_INK2      0x5B5F6D
!define LIGHT_INK3      0x80848F
!define LIGHT_ACCENT    0x0067C0
!define LIGHT_ON_ACCENT 0xFFFFFF

!define DARK_BG         0x1C1D24
!define DARK_BG_BGR     0x00241D1C
!define DARK_INK        0xF1F2F6
!define DARK_INK2       0xA9ADBB
!define DARK_INK3       0x7A7E8F
!define DARK_ACCENT     0x4CC2FF
!define DARK_ON_ACCENT  0x00213B

!define /ifndef IMAGE_ICON 1
!define /ifndef LR_LOADFROMFILE 0x0010
!define /ifndef STM_SETIMAGE 0x0172
!define /ifndef DWMWA_USE_IMMERSIVE_DARK_MODE 20
!define /ifndef DWMWA_CAPTION_COLOR 35

Var IsDark
Var InstalledVer
Var Dpi
Var ClientW
Var ClientH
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
Var hChkDesktop
Var hBtnBack
Var InstallFinished
Var hFontHero
Var VersionRelation
Var PassiveMode
Var UpdateMode
Var Relaunch
Var DeleteUserData
Var DataLeft
Var hCheckLabel
Var PageName
Var PageTitle

; Custom 4-page modern flow (no legacy MUI wizard chrome)
Page custom InstallPageCreate InstallPageLeave
Page instfiles "" InstFilesShow
Page custom FinishPageCreate FinishPageLeave

UninstPage custom un.ConfirmPageCreate un.ConfirmPageLeave
UninstPage instfiles "" un.InstFilesShow
UninstPage custom un.DonePageCreate


; Argus reference: Ray-lea/Argus @ 1bcb8b5018ca4673b2300c48c9c70dd9e77fa073.
; Native controls retain keyboard/focus/accessibility; coordinates are 96-DPI pixels.
!macro Place TYPE OUT X Y W H TEXT FONT
  Push ${X}
  Call ${U}ScalePx
  Pop $R1
  Push ${Y}
  Call ${U}ScalePx
  Pop $R2
  Push ${W}
  Call ${U}ScalePx
  Pop $R3
  Push ${H}
  Call ${U}ScalePx
  Pop $R4
  ${NSD_Create${TYPE}} $R1 $R2 $R3 $R4 "${TEXT}"
  Pop ${OUT}
  SendMessage ${OUT} ${WM_SETFONT} ${FONT} 1
!macroend
!macro Text OUT Y H TEXT FONT ROLE
  !insertmacro Place Label ${OUT} 24 ${Y} 452 ${H} "${TEXT}" ${FONT}
  System::Call 'user32::SetWindowLongW(p ${OUT}, i -16, i 0x50000181)'
  Push ${ROLE}
  Push ${OUT}
  Call ${U}PaintControl
  ModernControls::Label /NOUNLOAD ${OUT} $IsDark ${ROLE}
!macroend
!macro Logo Y
  !insertmacro Place Icon $hIconImg 218 ${Y} 64 64 "" $hFontSub
  Push 0
  Push $hIconImg
  Call ${U}PaintControl
  Push 64
  Call ${U}ScalePx
  Pop $R1
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i 1, i $R1, i $R1, i 0x10) p.r0'
  SendMessage $hIconImg 0x172 1 $0
!macroend
!macro Primary Y TEXT CALLBACK
  !insertmacro Place Button $hBtnInstall 162 ${Y} 176 40 "${TEXT}" $hFontBtn
  Push $hBtnInstall
  Call ${U}StylePrimaryButton
  ${NSD_OnClick} $hBtnInstall ${CALLBACK}
!macroend
!macro Link Y TEXT CALLBACK
  !insertmacro Place Button $hBtnBack 162 ${Y} 176 24 "${TEXT}" $hFontSub
  ${If} $IsDark == 1
    ModernControls::Link /NOUNLOAD $hBtnBack 0x00FFC24C ${DARK_BG_BGR}
  ${Else}
    ModernControls::Link /NOUNLOAD $hBtnBack 0x00C06700 ${LIGHT_BG_BGR}
  ${EndIf}
  ${NSD_OnClick} $hBtnBack ${CALLBACK}
!macroend
!macro Check Y TEXT CHECKED CALLBACK
  !insertmacro Place Checkbox $hChkDesktop 24 ${Y} 16 22 "" $hFontSub
  !insertmacro Place Label $hCheckLabel 48 ${Y} 404 22 "${TEXT}" $hFontSub
  SendMessage $hChkDesktop ${BM_SETCHECK} ${CHECKED} 0
  Push 1
  Push $hCheckLabel
  Call ${U}PaintControl
  ModernControls::Label /NOUNLOAD $hCheckLabel $IsDark 1
  ${If} $IsDark == 1
    SetCtlColors $hChkDesktop ${DARK_INK} ${DARK_BG}
    System::Call 'uxtheme::SetWindowTheme(p $hChkDesktop, w "DarkMode_Explorer", p 0)'
  ${Else}
    SetCtlColors $hChkDesktop ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}
  ModernControls::CenterCheck /NOUNLOAD $hChkDesktop $hCheckLabel $Dpi
  ${NSD_OnClick} $hCheckLabel ${CALLBACK}
!macroend

; Scale a 96-DPI pixel value to current window DPI: Push val -> Pop scaled
Function ScalePx
  Pop $R0
  IntOp $R0 $R0 * $Dpi
  IntOp $R0 $R0 / 96
  Push $R0
FunctionEnd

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
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_CAPTION_COLOR}, *i ${DARK_BG_BGR}, i 4)'
  ${Else}
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_CAPTION_COLOR}, *i ${LIGHT_BG_BGR}, i 4)'
  ${EndIf}
FunctionEnd

; Stack: role (0=ink, 1=ink2, 2=ink3, 3=accent_link, 4=primary_btn), hwnd
Function PaintControl
  ; Preserve layout registers: callers still need the button width in $R1.
  Exch $R0 ; hwnd
  Exch 1
  Exch $R1 ; role
  ${If} $IsDark == 1
    ${If} $R1 == 0
      SetCtlColors $R0 ${DARK_INK} ${DARK_BG}
    ${ElseIf} $R1 == 1
      SetCtlColors $R0 ${DARK_INK2} ${DARK_BG}
    ${ElseIf} $R1 == 2
      SetCtlColors $R0 ${DARK_INK3} ${DARK_BG}
    ${ElseIf} $R1 == 3
      SetCtlColors $R0 ${DARK_ACCENT} ${DARK_BG}
    ${Else}
      SetCtlColors $R0 ${DARK_ON_ACCENT} ${DARK_ACCENT}
    ${EndIf}
  ${Else}
    ${If} $R1 == 0
      SetCtlColors $R0 ${LIGHT_INK} ${LIGHT_BG}
    ${ElseIf} $R1 == 1
      SetCtlColors $R0 ${LIGHT_INK2} ${LIGHT_BG}
    ${ElseIf} $R1 == 2
      SetCtlColors $R0 ${LIGHT_INK3} ${LIGHT_BG}
    ${ElseIf} $R1 == 3
      SetCtlColors $R0 ${LIGHT_ACCENT} ${LIGHT_BG}
    ${Else}
      SetCtlColors $R0 ${LIGHT_ON_ACCENT} ${LIGHT_ACCENT}
    ${EndIf}
  ${EndIf}
  Pop $R1
  Pop $R0
FunctionEnd

; Resize $HWNDPARENT to a crisp 480x360 (at 96 DPI) client area, centered on screen
Function ResizeParentWindow
  StrCpy $Dpi 96
  System::Call 'user32::GetDpiForWindow(p $HWNDPARENT) i.r0'
  ${If} $0 > 0
    StrCpy $Dpi $0
  ${EndIf}

  Push 500
  Call ScalePx
  Pop $ClientW
  Push 360
  Call ScalePx
  Pop $ClientH

  ; Compute outer window size for desired client size
  System::Call '*(i 0, i 0, i $ClientW, i $ClientH) p.r1'
  System::Call 'user32::GetWindowLongW(p $HWNDPARENT, i -16) i.r2'
  System::Call 'user32::GetWindowLongW(p $HWNDPARENT, i -20) i.r3'
  System::Call 'user32::AdjustWindowRectEx(p r1, i r2, i 0, i r3)'
  System::Call '*$1(i .r4, i .r5, i .r6, i .r7)'
  System::Free $1
  IntOp $6 $6 - $4 ; outer W
  IntOp $7 $7 - $5 ; outer H

  ; Center on primary work area
  System::Call 'user32::GetSystemMetrics(i 0) i.r4' ; SM_CXSCREEN
  System::Call 'user32::GetSystemMetrics(i 1) i.r5' ; SM_CYSCREEN
  IntOp $4 $4 - $6
  IntOp $4 $4 / 2
  IntOp $5 $5 - $7
  IntOp $5 $5 / 2
  System::Call 'user32::SetWindowPos(p $HWNDPARENT, p 0, i r4, i r5, i r6, i r7, i 0x0004)'
  ; Fixed-size installer window: no maximize affordance.
  System::Call 'user32::GetWindowLongW(p $HWNDPARENT, i -16) i.r0'
  IntOp $0 $0 & 4294901759 ; ~WS_MAXIMIZEBOX (0x00010000)
  System::Call 'user32::SetWindowLongW(p $HWNDPARENT, i -16, i r0)'
FunctionEnd

Function HideLegacyChrome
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
  GetDlgItem $0 $HWNDPARENT 1039 ; Legacy top-left icon
  ShowWindow $0 ${SW_HIDE}
  ${If} $IsDark == 1
    SetCtlColors $HWNDPARENT ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $HWNDPARENT ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}
FunctionEnd

; Round using the actual control size so painting/layout helpers cannot supply stale dimensions.
; Stack: diameterPx, h, w, hwnd (h/w retained for existing callers).
; Use a real BUTTON for Tab/Enter/Space and draw its complete rounded surface.
Function StylePrimaryButton
  Pop $8
  Push 8
  Call ScalePx
  Pop $R7
  ${If} $IsDark == 1
    ModernControls::Apply /NOUNLOAD $8 $R7 0x003B2100 0x00FFC24C ${DARK_BG_BGR}
  ${Else}
    ModernControls::Apply /NOUNLOAD $8 $R7 0x00FFFFFF 0x00C06700 ${LIGHT_BG_BGR}
  ${EndIf}
FunctionEnd

Function .onInit
StrCpy $InstallFinished 0
  StrCpy $PassiveMode 0
  StrCpy $UpdateMode 0
  StrCpy $Relaunch 0
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/P" $1
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "/R" $1
  ${IfNot} ${Errors}
    StrCpy $Relaunch 1
  ${EndIf}
  ReadRegStr $InstalledVer HKCU "${UNINST_KEY}" "DisplayVersion"
  StrCpy $VersionRelation 2
  ${If} $InstalledVer != ""
    ${VersionCompare} "${AppVersion}" "$InstalledVer" $VersionRelation
  ${EndIf}
  ${If} $InstalledVer != ""
  ${AndIf} $VersionRelation == 2
    ${If} $PassiveMode == 1
    ${OrIf} ${Silent}
      SetErrorLevel 3
      Quit
    ${EndIf}
  ${EndIf}
  Call DetectTheme
  InitPluginsDir
  File "/oname=$PLUGINSDIR\app.ico" "${IconPath}"
FunctionEnd

Function .onGUIInit
Call ResizeParentWindow
Call ApplyDarkTitleBar
  ModernControls::Captionless /NOUNLOAD $HWNDPARENT $Dpi
Call HideLegacyChrome
  ModernControls::Font /NOUNLOAD $Dpi 30 600
  Pop $hFontHero
  ModernControls::Font /NOUNLOAD $Dpi 24 600
  Pop $hFontTitle
  ModernControls::Font /NOUNLOAD $Dpi 14 400
  Pop $hFontSub
  ModernControls::Font /NOUNLOAD $Dpi 12 400
  Pop $hFontMeta
  ModernControls::Font /NOUNLOAD $Dpi 14 600
  Pop $hFontBtn
  ModernControls::Font /NOUNLOAD $Dpi 12 400
  Pop $hFontSmall
FunctionEnd

!define U ""
Function InstallPageCreate
${If} $PassiveMode == 1
    Abort
  ${EndIf}
  StrCpy $PageName "main"
  Call HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x14)'
  Push 0
  Push $Dialog
  Call PaintControl

  !insertmacro Logo 34
  !insertmacro Text $0 108 44 "${APP_NAME}" $hFontHero 0
  !insertmacro Text $0 154 44 "简洁、原生、低占用的 Windows 任务栏歌词" $hFontSub 1
  StrCpy $PageTitle "版本 ${AppVersion}"
  StrCpy $0 "立即安装"
  ${If} $InstalledVer != ""
    ${If} $VersionRelation == 1
      StrCpy $PageTitle "将从版本 $InstalledVer 升级到 ${AppVersion}"
      StrCpy $0 "立即升级"
    ${ElseIf} $VersionRelation == 0
      StrCpy $PageTitle "已安装版本 $InstalledVer，重新安装可更新或修复程序文件"
      StrCpy $0 "重新安装"
    ${Else}
      StrCpy $PageTitle "已安装更新的版本 $InstalledVer。如需安装 ${AppVersion}，请先卸载。"
    ${EndIf}
  ${EndIf}
  StrCpy $8 $0
  !insertmacro Text $0 204 36 "$PageTitle" $hFontSmall 2
  !insertmacro Primary 250 "$8" OnInstallClick
  ${If} $InstalledVer != ""
  ${AndIf} $VersionRelation == 2
    EnableWindow $hBtnInstall 0
  ${EndIf}
  !insertmacro Place Label $hPathLabel 24 320 380 20 "安装位置：$INSTDIR" $hFontSmall
  System::Call 'user32::SetWindowLongW(p $hPathLabel, i -16, i 0x50008180)'
  Push 2
  Push $hPathLabel
  Call PaintControl
  ModernControls::Label /NOUNLOAD $hPathLabel $IsDark 2
  ${If} $InstalledVer == ""
    !insertmacro Place Button $hBtnChange 412 316 64 24 "更改" $hFontSmall
    ${If} $IsDark == 1
      ModernControls::Link /NOUNLOAD $hBtnChange 0x00FFC24C ${DARK_BG_BGR}
    ${Else}
      ModernControls::Link /NOUNLOAD $hBtnChange 0x00C06700 ${LIGHT_BG_BGR}
    ${EndIf}
    ${NSD_OnClick} $hBtnChange OnChangeDirClick
  ${EndIf}
  ModernControls::CaptionButtons /NOUNLOAD $Dialog $HWNDPARENT $Dpi $IsDark $hFontSmall
  nsDialogs::Show
FunctionEnd

Function OnInstallClick
Pop $0
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p r0)'
FunctionEnd

Function OnChangeDirClick
  Pop $0
  ${If} $InstalledVer != ""
    Return
  ${EndIf}
  nsDialogs::SelectFolderDialog "选择 ${APP_NAME} 安装位置" "$INSTDIR"
  Pop $0
  ${If} $0 != "error"
  ${AndIf} $0 != ""
    StrCpy $INSTDIR $0
    ${NSD_SetText} $hPathLabel "安装位置: $INSTDIR"
  ${EndIf}
FunctionEnd

Function InstallPageLeave
${If} $InstalledVer != ""
  ${AndIf} $VersionRelation == 2
    Abort
  ${EndIf}
FunctionEnd

Function InstFilesShow
StrCpy $PageName "progress"
  StrCpy $PageTitle "正在安装 ${APP_NAME}…"
  ${If} $UpdateMode == 1
    StrCpy $PageTitle "正在更新 ${APP_NAME}…"
  ${ElseIf} $InstalledVer != ""
  ${AndIf} $VersionRelation == 1
    StrCpy $PageTitle "正在更新 ${APP_NAME}…"
  ${EndIf}
  Call HideLegacyChrome
  FindWindow $Dialog "#32770" "" $HWNDPARENT
  Push 0
  Push $Dialog
  Call PaintControl
  ModernControls::ProgressPage /NOUNLOAD $Dialog $HWNDPARENT $Dpi $IsDark $hFontTitle $hFontSmall "$PageTitle" "$PLUGINSDIR\app.ico" "正在准备…"
FunctionEnd

Function FinishPageCreate
${If} $PassiveMode == 1
    Abort
  ${EndIf}
  StrCpy $InstallFinished 1
  StrCpy $Relaunch 1
  StrCpy $PageName "finish"
  Call HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x14)'
  Push 0
  Push $Dialog
  Call PaintControl

  !insertmacro Logo 34
  !insertmacro Text $0 110 36 "安装完成" $hFontTitle 0
  !insertmacro Text $0 150 22 "${APP_NAME} 已安装到本机，可随时从开始菜单打开。" $hFontSub 1
  !insertmacro Check 185 "创建桌面快捷方式" 1 ToggleCheck
  !insertmacro Primary 228 "启动 ${APP_NAME}" OnLaunchClick
  !insertmacro Link 280 "关闭" CloseOnly
  GetFunctionAddress $0 EnableFinishClose
  nsDialogs::CreateTimer $0 50
  ModernControls::CaptionButtons /NOUNLOAD $Dialog $HWNDPARENT $Dpi $IsDark $hFontSmall
  nsDialogs::Show
FunctionEnd

Function OnLaunchClick
  Pop $0
  StrCpy $Relaunch 1
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p r0)'
FunctionEnd


Function RunApp
  ClearErrors
  SetOutPath "$INSTDIR"
  ; 优先普通启动：提权实例嵌入中完整性 Explorer 任务栏时窗口可见却不合成画面（歌词全空）。
  ; 若 Explorer 本身以管理员运行，普通进程嵌入会被拒，应用侧自动回退贴边窗口显示。
  ExecShell "open" "$INSTDIR\${APP_EXE}" "" SW_SHOWNORMAL
  ${If} ${Errors}
    ; 普通启动失败时退回管理员启动，保证程序仍能打开。
    ClearErrors
    ExecShell "runas" "$INSTDIR\${APP_EXE}" "" SW_SHOWNORMAL
    ${If} ${Errors}
      MessageBox MB_OK|MB_ICONEXCLAMATION "无法启动 ${APP_NAME}，请检查安装目录中的程序文件。"
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd
Function ToggleCheck
  Pop $0
  SendMessage $hChkDesktop ${BM_GETCHECK} 0 0 $0
  IntOp $0 $0 ^ 1
  SendMessage $hChkDesktop ${BM_SETCHECK} $0 0
FunctionEnd
Function CloseOnly
  Pop $0
  StrCpy $Relaunch 0
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p r0)'
FunctionEnd
Function FinishPageLeave
  SendMessage $hChkDesktop ${BM_GETCHECK} 0 0 $0
  ${If} $0 == ${BST_CHECKED}
    CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"
  ${EndIf}
  ${If} $Relaunch == 1
    Call RunApp
  ${EndIf}
FunctionEnd
Function .onInstSuccess
  ${If} $Relaunch == 1
    ${If} $PassiveMode == 1
    ${OrIf} ${Silent}
      Call RunApp
    ${EndIf}
  ${EndIf}
FunctionEnd

Function EnableFinishClose
  GetDlgItem $0 $HWNDPARENT 2
  EnableWindow $0 1
  System::Call 'user32::GetSystemMenu(p $HWNDPARENT, i 0) p.r0'
  System::Call 'user32::EnableMenuItem(p r0, i 0xF060, i 0)'
  System::Call 'user32::DrawMenuBar(p $HWNDPARENT)'
  GetFunctionAddress $0 EnableFinishClose
  nsDialogs::KillTimer $0
FunctionEnd

Function .onUserAbort
  ${If} $InstallFinished == 1
    StrCpy $Relaunch 0
    Call FinishPageLeave
    SetErrorLevel 0
  ${EndIf}
FunctionEnd

Section "Main"
  DetailPrint "正在关闭正在运行的 ${APP_NAME}…"
  stop_retry:
  ModernControls::StopApplication /NOUNLOAD "$INSTDIR\${APP_EXE}"
  Pop $0
  ${If} $0 != 0
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "无法关闭 ${APP_NAME}（错误 $0），请关闭程序后重试。" IDRETRY stop_retry
    SetErrorLevel 2
    Quit
  ${EndIf}

  DetailPrint "正在写入程序文件…"
  SetOutPath "$INSTDIR"
  copy_retry:
  ClearErrors
  File "${PayloadDir}\${APP_EXE}"
  ${If} ${Errors}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "程序文件写入失败，请检查文件占用或安装目录权限。" IDRETRY copy_retry
    SetErrorLevel 2
    Quit
  ${EndIf}
  File /nonfatal "${PayloadDir}\README.md"
  File /nonfatal "${PayloadDir}\OFL.txt"
  File /nonfatal "${PayloadDir}\LICENSE.TaskbarLyrics.txt"

  ; External demo GIFs & optional fonts
  SetOutPath "$INSTDIR\assets\demos"
  File /nonfatal /r "${PayloadDir}\assets\demos\*.*"

  SetOutPath "$INSTDIR\assets\fonts"
  File /nonfatal /r "${PayloadDir}\assets\fonts\*.*"

  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  DetailPrint "正在创建快捷方式…"
  ; Start Menu shortcut
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"


  ; Preserve the app's existing startup choice, including the old installer value.
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "taskbar-lyrics-rs"
  ReadRegStr $1 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaskbarLyricsRS"
  ${If} $0 != ""
  ${OrIf} $1 != ""
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "taskbar-lyrics-rs" '"$INSTDIR\${APP_EXE}"'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaskbarLyricsRS"
  ${EndIf}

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
  DetailPrint "正在关闭正在运行的 ${APP_NAME}…"
  stop_retry:
  ModernControls::StopApplication /NOUNLOAD "$INSTDIR\${APP_EXE}"
  Pop $0
  ${If} $0 != 0
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "无法关闭 ${APP_NAME}（错误 $0），请关闭程序后重试。" IDRETRY stop_retry
    SetErrorLevel 2
    Quit
  ${EndIf}

  DetailPrint "正在移除程序文件…"
  ClearErrors
  Delete "$INSTDIR\${APP_EXE}"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONEXCLAMATION "程序文件仍被占用，卸载未完成。请关闭程序后重试。"
    SetErrorLevel 2
    Quit
  ${EndIf}
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\OFL.txt"
  Delete "$INSTDIR\LICENSE.TaskbarLyrics.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\assets"
  SetOutPath "$TEMP"
  RMDir "$INSTDIR"

  DetailPrint "正在删除快捷方式…"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaskbarLyricsRS"

  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "taskbar-lyrics-rs"
  ${If} $DeleteUserData == 1
    RMDir /r "$APPDATA\taskbar-lyrics-rs"
    IfFileExists "$APPDATA\taskbar-lyrics-rs\*.*" 0 +2
      StrCpy $DataLeft "$APPDATA\taskbar-lyrics-rs"
    RMDir /r "$LOCALAPPDATA\taskbar-lyrics-rs"
    IfFileExists "$LOCALAPPDATA\taskbar-lyrics-rs\*.*" 0 +2
      StrCpy $DataLeft "$DataLeft $LOCALAPPDATA\taskbar-lyrics-rs"
  ${EndIf}
  SetAutoClose true
SectionEnd

!undef U
!define U "un."
; ---- Modern Argus-style Uninstaller UI ----------------------------------------
Function un.ScalePx
  Pop $R0
  IntOp $R0 $R0 * $Dpi
  IntOp $R0 $R0 / 96
  Push $R0
FunctionEnd

Function un.DetectTheme
  StrCpy $IsDark 0
  ReadRegDWORD $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "AppsUseLightTheme"
  ${If} ${Errors}
    ClearErrors
  ${ElseIf} $0 == 0
    StrCpy $IsDark 1
  ${EndIf}
FunctionEnd

Function un.ApplyDarkTitleBar
  ${If} $IsDark == 1
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_USE_IMMERSIVE_DARK_MODE}, *i 1, i 4)'
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_CAPTION_COLOR}, *i ${DARK_BG_BGR}, i 4)'
  ${Else}
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_CAPTION_COLOR}, *i ${LIGHT_BG_BGR}, i 4)'
  ${EndIf}
FunctionEnd

Function un.PaintControl
  Pop $R0
  Pop $R1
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

Function un.StylePrimaryButton
  Pop $8
  Push 8
  Call un.ScalePx
  Pop $R7
  ${If} $IsDark == 1
    ModernControls::Apply /NOUNLOAD $8 $R7 0x003B2100 0x00FFC24C ${DARK_BG_BGR}
  ${Else}
    ModernControls::Apply /NOUNLOAD $8 $R7 0x00FFFFFF 0x00C06700 ${LIGHT_BG_BGR}
  ${EndIf}
FunctionEnd

Function un.ResizeParentWindow
  StrCpy $Dpi 96
  System::Call 'user32::GetDpiForWindow(p $HWNDPARENT) i.r0'
  ${If} $0 > 0
    StrCpy $Dpi $0
  ${EndIf}
  Push 500
  Call un.ScalePx
  Pop $ClientW
  Push 360
  Call un.ScalePx
  Pop $ClientH

  System::Call '*(i 0, i 0, i $ClientW, i $ClientH) p.r1'
  System::Call 'user32::GetWindowLongW(p $HWNDPARENT, i -16) i.r2'
  System::Call 'user32::GetWindowLongW(p $HWNDPARENT, i -20) i.r3'
  System::Call 'user32::AdjustWindowRectEx(p r1, i r2, i 0, i r3)'
  System::Call '*$1(i .r4, i .r5, i .r6, i .r7)'
  System::Free $1
  IntOp $6 $6 - $4
  IntOp $7 $7 - $5

  System::Call 'user32::GetSystemMetrics(i 0) i.r4'
  System::Call 'user32::GetSystemMetrics(i 1) i.r5'
  IntOp $4 $4 - $6
  IntOp $4 $4 / 2
  IntOp $5 $5 - $7
  IntOp $5 $5 / 2
  System::Call 'user32::SetWindowPos(p $HWNDPARENT, p 0, i r4, i r5, i r6, i r7, i 0x0004)'
  ; Fixed-size installer window: no maximize affordance.
  System::Call 'user32::GetWindowLongW(p $HWNDPARENT, i -16) i.r0'
  IntOp $0 $0 & 4294901759 ; ~WS_MAXIMIZEBOX (0x00010000)
  System::Call 'user32::SetWindowLongW(p $HWNDPARENT, i -16, i r0)'
FunctionEnd

Function un.HideLegacyChrome
  GetDlgItem $0 $HWNDPARENT 1
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 2
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 3
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1028
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1256
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1035
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1036
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1039
  ShowWindow $0 ${SW_HIDE}
  ${If} $IsDark == 1
    SetCtlColors $HWNDPARENT ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $HWNDPARENT ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}
FunctionEnd

Function un.onInit
StrCpy $InstallFinished 0
  StrCpy $DeleteUserData 0
  StrCpy $DataLeft ""
  Call un.DetectTheme
  InitPluginsDir
  File "/oname=$PLUGINSDIR\app.ico" "${IconPath}"
FunctionEnd

Function un.onGUIInit
Call un.ResizeParentWindow
Call un.ApplyDarkTitleBar
  ModernControls::Captionless /NOUNLOAD $HWNDPARENT $Dpi
Call un.HideLegacyChrome
  ModernControls::Font /NOUNLOAD $Dpi 30 600
  Pop $hFontHero
  ModernControls::Font /NOUNLOAD $Dpi 24 600
  Pop $hFontTitle
  ModernControls::Font /NOUNLOAD $Dpi 14 400
  Pop $hFontSub
  ModernControls::Font /NOUNLOAD $Dpi 12 400
  Pop $hFontMeta
  ModernControls::Font /NOUNLOAD $Dpi 14 600
  Pop $hFontBtn
  ModernControls::Font /NOUNLOAD $Dpi 12 400
  Pop $hFontSmall
FunctionEnd

Function un.ConfirmPageCreate
StrCpy $PageName "uninstall-confirm"
  Call un.HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x14)'
  Push 0
  Push $Dialog
  Call un.PaintControl

  !insertmacro Logo 34
  !insertmacro Text $0 110 36 "卸载 ${APP_NAME}" $hFontTitle 0
  !insertmacro Text $0 150 22 "将从本机移除 ${APP_NAME} ${AppVersion}。" $hFontSub 1
  !insertmacro Check 185 "同时删除设置、歌词缓存与日志" 0 un.ToggleCheck
  !insertmacro Primary 228 "卸载" un.OnConfirmClick
  !insertmacro Link 280 "取消" un.Cancel
  ModernControls::CaptionButtons /NOUNLOAD $Dialog $HWNDPARENT $Dpi $IsDark $hFontSmall
  nsDialogs::Show
FunctionEnd

Function un.OnConfirmClick
Pop $0
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p r0)'
FunctionEnd

Function un.InstFilesShow
StrCpy $PageName "uninstall-progress"
  Call un.HideLegacyChrome
  FindWindow $Dialog "#32770" "" $HWNDPARENT
  Push 0
  Push $Dialog
  Call un.PaintControl
  ModernControls::ProgressPage /NOUNLOAD $Dialog $HWNDPARENT $Dpi $IsDark $hFontTitle $hFontSmall "正在卸载 ${APP_NAME}…" "$PLUGINSDIR\app.ico" "正在准备…"
FunctionEnd

Function un.DonePageCreate
StrCpy $InstallFinished 1
  StrCpy $PageName "uninstall-done"
  Call un.HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x14)'
  Push 0
  Push $Dialog
  Call un.PaintControl

  !insertmacro Logo 34
  !insertmacro Text $0 110 36 "卸载完成" $hFontTitle 0
  !insertmacro Text $0 150 22 "${APP_NAME} 已从本机移除。" $hFontSub 1
  ${If} $DataLeft != ""
    !insertmacro Text $0 180 36 "部分用户数据未能删除：$DataLeft" $hFontSmall 2
  ${EndIf}
  !insertmacro Primary 228 "关闭" un.OnDoneClick
  GetFunctionAddress $0 un.EnableDoneClose
  nsDialogs::CreateTimer $0 50
  ModernControls::CaptionButtons /NOUNLOAD $Dialog $HWNDPARENT $Dpi $IsDark $hFontSmall
  nsDialogs::Show
FunctionEnd

Function un.OnDoneClick
  Pop $0
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 1, p r0)'
FunctionEnd

Function un.EnableDoneClose
  GetDlgItem $0 $HWNDPARENT 2
  EnableWindow $0 1
  System::Call 'user32::GetSystemMenu(p $HWNDPARENT, i 0) p.r0'
  System::Call 'user32::EnableMenuItem(p r0, i 0xF060, i 0)'
  System::Call 'user32::DrawMenuBar(p $HWNDPARENT)'
  GetFunctionAddress $0 un.EnableDoneClose
  nsDialogs::KillTimer $0
FunctionEnd

Function un.onUserAbort
  ${If} $InstallFinished == 1
    SetErrorLevel 0
  ${EndIf}
FunctionEnd

Function un.ToggleCheck
  Pop $0
  SendMessage $hChkDesktop ${BM_GETCHECK} 0 0 $0
  IntOp $0 $0 ^ 1
  SendMessage $hChkDesktop ${BM_SETCHECK} $0 0
FunctionEnd
Function un.Cancel
  Pop $0
  GetDlgItem $0 $HWNDPARENT 2
  EnableWindow $0 1
  System::Call 'user32::PostMessageW(p $HWNDPARENT, i ${WM_COMMAND}, p 2, p r0)'
FunctionEnd
Function un.ConfirmPageLeave
  SendMessage $hChkDesktop ${BM_GETCHECK} 0 0 $DeleteUserData
FunctionEnd
!undef U
