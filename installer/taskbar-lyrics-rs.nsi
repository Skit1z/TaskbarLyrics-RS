; TaskbarLyrics RS - Argus-style modern single-page NSIS installer
; Invoked by scripts/publish-release.ps1:
;   makensis /INPUTCHARSET UTF8 /DAppVersion=x.y.z /DPayloadDir=... /DIconPath=... /DOutFile=... installer/taskbar-lyrics-rs.nsi

Unicode True
XPStyle on
ManifestDPIAware true
SetCompressor /SOLID lzma
SetCompressorDictSize 32

!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!include "WinMessages.nsh"
!include "FileFunc.nsh"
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

; Theme colors (exact Argus Light & Dark palettes, matching DWMWA_CAPTION_COLOR)
!define LIGHT_BG        0xECEFF4
!define LIGHT_BG_BGR    0x00F4EFEC
!define LIGHT_INK       0x1B1C22
!define LIGHT_INK2      0x5B5F6D
!define LIGHT_INK3      0x7A7E8F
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
Var hBtnLaunch
Var hChkDesktop
Var hChkAutoStart
Var hBtnStartInstall
Var hBtnBack
Var OptDesktopShortcut
Var OptAutoStart
Var InstallFinished

; Custom 4-page modern flow (no legacy MUI wizard chrome)
Page custom InstallPageCreate InstallPageLeave
Page custom OptionsPageCreate OptionsPageLeave
Page instfiles "" InstFilesShow
Page custom FinishPageCreate

UninstPage custom un.ConfirmPageCreate
UninstPage instfiles "" un.InstFilesShow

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

  Push 480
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
FunctionEnd

Function ExpandDialogToParent
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x0014)'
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
Function RoundControl
  Pop $R0 ; hwnd
  Pop $R1 ; w
  Pop $R2 ; h
  Pop $R3 ; ellipse diameter
  System::Call '*(i 0, i 0, i 0, i 0) p.r4'
  System::Call 'user32::GetClientRect(p $R0, p r4)'
  System::Call '*$4(i, i, i .R1, i .R2)'
  System::Free $4
  IntOp $R1 $R1 + 1
  IntOp $R2 $R2 + 1
  System::Call 'gdi32::CreateRoundRectRgn(i 0, i 0, i $R1, i $R2, i $R3, i $R3) p.r4'
  ${If} $4 != 0
    System::Call 'user32::SetWindowRgn(p $R0, p r4, i 1) i.r5'
    ${If} $5 == 0
      System::Call 'gdi32::DeleteObject(p r4)'
    ${EndIf}
  ${EndIf}
FunctionEnd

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
  Call ResizeParentWindow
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

  ; 1. Centered 64x64 app icon (x = (ClientW - 64)/2, y = 32)
  Push 64
  Call ScalePx
  Pop $R1 ; icon size
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 32
  Call ScalePx
  Pop $R3
  ${NSD_CreateIcon} $R2 $R3 $R1 $R1 ""
  Pop $hIconImg
  Push 0
  Push $hIconImg
  Call PaintControl
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i ${IMAGE_ICON}, i $R1, i $R1, i ${LR_LOADFROMFILE}) p.r0'
  ${If} $0 != 0
    SendMessage $hIconImg ${STM_SETIMAGE} ${IMAGE_ICON} $0
  ${EndIf}

  ; Full-width horizontal margin (24px each side)
  Push 24
  Call ScalePx
  Pop $R4 ; margin
  IntOp $R5 $ClientW - $R4
  IntOp $R5 $R5 - $R4 ; inner width

  ; 2. Centered title (y = 110, h = 38)
  Push 110
  Call ScalePx
  Pop $R3
  Push 38
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "${APP_NAME}"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call PaintControl

  ; 3. Centered subtitle (y = 152, h = 22)
  Push 152
  Call ScalePx
  Pop $R3
  Push 22
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "简洁、原生、低占用的 Windows 任务栏歌词"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call PaintControl

  ; 4. Centered version / installed status (y = 184, h = 20)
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

  Push 184
  Call ScalePx
  Pop $R3
  Push 20
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "$1"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontMeta 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 2
  Push $0
  Call PaintControl

  ; 5. Modern flat rounded Fluent Blue primary button (184x42, centered, y = 224)
  Push 184
  Call ScalePx
  Pop $R1 ; btnW
  Push 42
  Call ScalePx
  Pop $R6 ; btnH
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 224
  Call ScalePx
  Pop $R3
  ${NSD_CreateButton} $R2 $R3 $R1 $R6 "$2"
  Pop $hBtnInstall
  SendMessage $hBtnInstall ${WM_SETFONT} $hFontBtn 0
  ; SS_CENTER (0x1) | SS_NOTIFY (0x100) | SS_CENTERIMAGE (0x200) | SS_NOPREFIX (0x80)
  Push $hBtnInstall
  Call StylePrimaryButton
  ${NSD_OnClick} $hBtnInstall OnInstallClick

  ; 6. Bottom row: Install location (left) + Change link (right), y = ClientH - 38
  Push 38
  Call ScalePx
  Pop $R3
  IntOp $R3 $ClientH - $R3
  Push 22
  Call ScalePx
  Pop $R6
  Push 56
  Call ScalePx
  Pop $R7 ; changeW
  IntOp $R8 $R5 - $R7
  IntOp $R8 $R8 - 8 ; pathW
  ${If} $InstalledVer != ""
    StrCpy $R8 $R5
  ${EndIf}
  ${NSD_CreateLabel} $R4 $R3 $R8 $R6 "安装位置: $INSTDIR"
  Pop $hPathLabel
  SendMessage $hPathLabel ${WM_SETFONT} $hFontSmall 0
  System::Call 'user32::SetWindowLongW(p $hPathLabel, i -16, i 0x50008180)'
  Push 2
  Push $hPathLabel
  Call PaintControl

  ${If} $InstalledVer == ""
  IntOp $R9 $ClientW - $R4
  IntOp $R9 $R9 - $R7
  ${NSD_CreateLabel} $R9 $R3 $R7 $R6 "更改"
  Pop $hBtnChange
  SendMessage $hBtnChange ${WM_SETFONT} $hFontSmall 0
  ; SS_RIGHT (0x2) | SS_NOTIFY (0x100) | SS_NOPREFIX (0x80)
  System::Call 'user32::SetWindowLongW(p $hBtnChange, i -16, i 0x50000182)'
  Push 3
  Push $hBtnChange
  Call PaintControl
  ${NSD_OnClick} $hBtnChange OnChangeDirClick
  ${EndIf}

  nsDialogs::Show
FunctionEnd

Function OnInstallClick
  Pop $0
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 $0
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
FunctionEnd

Function OptionsPageCreate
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

  ; Default options: desktop shortcut ON, auto-start OFF (on first visit)
  ${If} $OptDesktopShortcut == ""
    StrCpy $OptDesktopShortcut 1
  ${EndIf}
  ${If} $OptAutoStart == ""
    StrCpy $OptAutoStart 0
  ${EndIf}

  Push 32
  Call ScalePx
  Pop $R4 ; left/right margin
  IntOp $R5 $ClientW - $R4
  IntOp $R5 $R5 - $R4 ; inner width

  ; Title (y = 40, h = 34)
  Push 40
  Call ScalePx
  Pop $R3
  Push 34
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "安装选项"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call PaintControl

  ; Subtitle (y = 80, h = 22)
  Push 80
  Call ScalePx
  Pop $R3
  Push 22
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "选择需要的附加选项，后续随时可在设置中更改"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call PaintControl

  ; Checkbox 1: Desktop shortcut (22px modern checkbox + themed label so dark mode text is crisp white)
  Push 96
  Call ScalePx
  Pop $R1
  Push 22
  Call ScalePx
  Pop $R7 ; checkbox box width
  IntOp $R8 $R1 + $R7
  IntOp $R2 $ClientW - $R8
  IntOp $R2 $R2 - $R4
  Push 132
  Call ScalePx
  Pop $R3
  Push 24
  Call ScalePx
  Pop $R6
  ${NSD_CreateCheckbox} $R1 $R3 $R7 $R6 ""
  Pop $hChkDesktop
  Push 0
  Push $hChkDesktop
  Call PaintControl
  ${If} $OptDesktopShortcut == 1
    ${NSD_Check} $hChkDesktop
  ${EndIf}
  ${NSD_CreateLabel} $R8 $R3 $R2 $R6 "创建桌面快捷方式"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000380)'
  Push 0
  Push $0
  Call PaintControl

  ; Checkbox 2: Auto-start on Windows login (y = 168, h = 24)
  Push 168
  Call ScalePx
  Pop $R3
  ${NSD_CreateCheckbox} $R1 $R3 $R7 $R6 ""
  Pop $hChkAutoStart
  Push 0
  Push $hChkAutoStart
  Call PaintControl
  ${If} $OptAutoStart == 1
    ${NSD_Check} $hChkAutoStart
  ${EndIf}
  ${NSD_CreateLabel} $R8 $R3 $R2 $R6 "开机时自动启动 ${APP_NAME}"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000380)'
  Push 0
  Push $0
  Call PaintControl

  ; Primary rounded Fluent Blue button: 开始安装 (184x42, centered, y = 224)
  Push 184
  Call ScalePx
  Pop $R1
  Push 42
  Call ScalePx
  Pop $R6
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 224
  Call ScalePx
  Pop $R3
  ${NSD_CreateButton} $R2 $R3 $R1 $R6 "开始安装"
  Pop $hBtnStartInstall
  SendMessage $hBtnStartInstall ${WM_SETFONT} $hFontBtn 0
  Push $hBtnStartInstall
  Call StylePrimaryButton
  ${NSD_OnClick} $hBtnStartInstall OnStartInstallClick

  ; Back link below primary button (y = 282)
  Push 282
  Call ScalePx
  Pop $R3
  Push 22
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "返回上一步"
  Pop $hBtnBack
  SendMessage $hBtnBack ${WM_SETFONT} $hFontSmall 0
  System::Call 'user32::SetWindowLongW(p $hBtnBack, i -16, i 0x50000181)'
  Push 3
  Push $hBtnBack
  Call PaintControl
  ${NSD_OnClick} $hBtnBack OnOptionsBackClick

  nsDialogs::Show
FunctionEnd

Function OnStartInstallClick
  ${NSD_GetState} $hChkDesktop $OptDesktopShortcut
  ${NSD_GetState} $hChkAutoStart $OptAutoStart
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 $0
FunctionEnd

Function OnOptionsBackClick
  ${NSD_GetState} $hChkDesktop $OptDesktopShortcut
  ${NSD_GetState} $hChkAutoStart $OptAutoStart
  GetDlgItem $0 $HWNDPARENT 3
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 3 $0
FunctionEnd

Function OptionsPageLeave
  ${NSD_GetState} $hChkDesktop $OptDesktopShortcut
  ${NSD_GetState} $hChkAutoStart $OptAutoStart
FunctionEnd

Function InstFilesShow
  Call HideLegacyChrome
  FindWindow $0 "#32770" "" $HWNDPARENT
  ${If} $0 != 0
    ; Expand instfiles inner dialog to fill $HWNDPARENT and match theme background
    System::Call 'user32::SetWindowPos(p r0, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x0014)'
    ${If} $IsDark == 1
      SetCtlColors $0 ${DARK_INK} ${DARK_BG}
    ${Else}
      SetCtlColors $0 ${LIGHT_INK} ${LIGHT_BG}
    ${EndIf}

    ; Hide legacy details box, show-details button, and small icon
    GetDlgItem $1 $0 1016
    ShowWindow $1 ${SW_HIDE}
    GetDlgItem $1 $0 1027
    ShowWindow $1 ${SW_HIDE}
    GetDlgItem $1 $0 1037
    ShowWindow $1 ${SW_HIDE}

    ; Center status label (1006) vertically & horizontally
    GetDlgItem $1 $0 1006
    Push 32
    Call ScalePx
    Pop $R4
    IntOp $R5 $ClientW - $R4
    IntOp $R5 $R5 - $R4
    Push 146
    Call ScalePx
    Pop $R3
    Push 26
    Call ScalePx
    Pop $R6
    System::Call 'user32::SetWindowPos(p r1, p 0, i $R4, i $R3, i $R5, i $R6, i 0x0014)'
    SendMessage $1 ${WM_SETFONT} $hFontSub 0
    System::Call 'user32::SetWindowLongW(p r1, i -16, i 0x50000181)'
    Push 0
    Push $1
    Call PaintControl

    ; Center sleek 8px Fluent Blue progress bar (1004)
    GetDlgItem $1 $0 1004
    Push 64
    Call ScalePx
    Pop $R4
    IntOp $R5 $ClientW - $R4
    IntOp $R5 $R5 - $R4
    Push 186
    Call ScalePx
    Pop $R3
    Push 8
    Call ScalePx
    Pop $R6
    System::Call 'user32::SetWindowPos(p r1, p 0, i $R4, i $R3, i $R5, i $R6, i 0x0014)'
    System::Call 'uxtheme::SetWindowTheme(p r1, w "", w "")'
    ${If} $IsDark == 1
      SendMessage $1 0x0409 0 0x00FFC24C ; PBM_SETBARCOLOR (#4CC2FF)
      SendMessage $1 0x2001 0 0x003F3533 ; PBM_SETBKCOLOR  (#33353F)
    ${Else}
      SendMessage $1 0x0409 0 0x00C06700 ; PBM_SETBARCOLOR (#0067C0)
      SendMessage $1 0x2001 0 0x00E2D9D5 ; PBM_SETBKCOLOR  (#D5D9E2)
    ${EndIf}
  ${EndIf}
FunctionEnd

Function FinishPageCreate
  StrCpy $InstallFinished 1
  Call HideLegacyChrome
  ; NSIS disables Cancel/SC_CLOSE during installation. The finish page must restore them.
  GetDlgItem $0 $HWNDPARENT 2
  EnableWindow $0 1
  System::Call 'user32::GetSystemMenu(p $HWNDPARENT, i 0) p.r0'
  System::Call 'user32::EnableMenuItem(p r0, i 0xF060, i 0)'
  System::Call 'user32::DrawMenuBar(p $HWNDPARENT)'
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

  ; Centered 64x64 icon
  Push 64
  Call ScalePx
  Pop $R1
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 46
  Call ScalePx
  Pop $R3
  ${NSD_CreateIcon} $R2 $R3 $R1 $R1 ""
  Pop $hIconImg
  Push 0
  Push $hIconImg
  Call PaintControl
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i ${IMAGE_ICON}, i $R1, i $R1, i ${LR_LOADFROMFILE}) p.r0'
  ${If} $0 != 0
    SendMessage $hIconImg ${STM_SETIMAGE} ${IMAGE_ICON} $0
  ${EndIf}

  Push 24
  Call ScalePx
  Pop $R4
  IntOp $R5 $ClientW - $R4
  IntOp $R5 $R5 - $R4

  ; Title
  Push 126
  Call ScalePx
  Pop $R3
  Push 38
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "安装完成"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call PaintControl

  ; Subtitle
  Push 170
  Call ScalePx
  Pop $R3
  Push 22
  Call ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "${APP_NAME} ${AppVersion} 已就绪"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call PaintControl

  ; Flat rounded Fluent Blue Launch button (184x42, centered, y = 224)
  Push 184
  Call ScalePx
  Pop $R1
  Push 42
  Call ScalePx
  Pop $R6
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 224
  Call ScalePx
  Pop $R3
  ${NSD_CreateButton} $R2 $R3 $R1 $R6 "立即启动"
  Pop $hBtnLaunch
  SendMessage $hBtnLaunch ${WM_SETFONT} $hFontBtn 0
  Push $hBtnLaunch
  Call StylePrimaryButton
  ${NSD_OnClick} $hBtnLaunch OnLaunchClick
  GetFunctionAddress $0 EnableFinishClose
  nsDialogs::CreateTimer $0 50

  nsDialogs::Show
FunctionEnd

Function OnLaunchClick
  Pop $0
  ClearErrors
  SetOutPath "$INSTDIR"
  ExecShell "open" "$INSTDIR\${APP_EXE}" "" SW_SHOWNORMAL
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONEXCLAMATION "无法启动 ${APP_NAME}，请检查安装目录中的程序文件。"
    Return
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 $0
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
    Quit
  ${EndIf}
FunctionEnd

Section "Main"
  ; Auto-close any running old instance before overwriting files
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
  Sleep 350

  SetOutPath "$INSTDIR"
  File "${PayloadDir}\${APP_EXE}"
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

  ; Start Menu shortcut
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"

  ; Optional desktop shortcut
  ${If} $OptDesktopShortcut == 1
    CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"
  ${EndIf}

  ; Optional Windows startup entry
  ${If} $OptAutoStart == 1
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaskbarLyricsRS" '"$INSTDIR\${APP_EXE}"'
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
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
  Sleep 350

  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\OFL.txt"
  Delete "$INSTDIR\LICENSE.TaskbarLyrics.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\assets"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TaskbarLyricsRS"

  SetAutoClose true
  MessageBox MB_OK|MB_ICONINFORMATION "${APP_NAME} 已卸载完成。"
SectionEnd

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
  Push 480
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
  ; Instant (<1ms) Win32 window check instead of slow cmd/tasklist process spawn
  System::Call 'user32::FindWindowW(p 0, w "taskbar-lyrics-rs") p.r0'
  ${If} $0 != 0
    MessageBox MB_YESNO|MB_ICONQUESTION "检测到 ${APP_NAME} 正在运行。$\r$\n$\r$\n卸载前需要先关闭正在运行的程序，是否立即关闭并继续卸载？" IDYES +2
    Abort
    nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
    Sleep 250
  ${EndIf}
  Call un.DetectTheme
  InitPluginsDir
  File "/oname=$PLUGINSDIR\app.ico" "${IconPath}"
  CreateFont $hFontTitle "Microsoft YaHei UI" 22 700
  CreateFont $hFontSub   "Microsoft YaHei UI" 10 400
  CreateFont $hFontMeta  "Microsoft YaHei UI" 9  400
  CreateFont $hFontBtn   "Microsoft YaHei UI" 11 700
  CreateFont $hFontSmall "Microsoft YaHei UI" 9  400
FunctionEnd

Function un.onGUIInit
  Call un.ResizeParentWindow
  Call un.ApplyDarkTitleBar
  Call un.HideLegacyChrome
FunctionEnd

Function un.ConfirmPageCreate
  Call un.HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x0014)'
  ${If} $IsDark == 1
    SetCtlColors $Dialog ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $Dialog ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}

  Push 64
  Call un.ScalePx
  Pop $R1
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 32
  Call un.ScalePx
  Pop $R3
  ${NSD_CreateIcon} $R2 $R3 $R1 $R1 ""
  Pop $hIconImg
  Push 0
  Push $hIconImg
  Call un.PaintControl
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i ${IMAGE_ICON}, i $R1, i $R1, i ${LR_LOADFROMFILE}) p.r0'
  ${If} $0 != 0
    SendMessage $hIconImg ${STM_SETIMAGE} ${IMAGE_ICON} $0
  ${EndIf}

  Push 24
  Call un.ScalePx
  Pop $R4
  IntOp $R5 $ClientW - $R4
  IntOp $R5 $R5 - $R4

  Push 110
  Call un.ScalePx
  Pop $R3
  Push 38
  Call un.ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "卸载 ${APP_NAME}"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call un.PaintControl

  Push 156
  Call un.ScalePx
  Pop $R3
  Push 22
  Call un.ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "将移除程序文件、快捷方式及开机自启项（保留用户配置）"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call un.PaintControl

  Push 184
  Call un.ScalePx
  Pop $R1
  Push 42
  Call un.ScalePx
  Pop $R6
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 214
  Call un.ScalePx
  Pop $R3
  ${NSD_CreateButton} $R2 $R3 $R1 $R6 "确认卸载"
  Pop $hBtnInstall
  SendMessage $hBtnInstall ${WM_SETFONT} $hFontBtn 0
  Push $hBtnInstall
  Call un.StylePrimaryButton
  ${NSD_OnClick} $hBtnInstall un.OnConfirmClick

  Push 38
  Call un.ScalePx
  Pop $R3
  IntOp $R3 $ClientH - $R3
  Push 22
  Call un.ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "卸载位置: $INSTDIR"
  Pop $hPathLabel
  SendMessage $hPathLabel ${WM_SETFONT} $hFontSmall 0
  System::Call 'user32::SetWindowLongW(p $hPathLabel, i -16, i 0x50008180)'
  Push 2
  Push $hPathLabel
  Call un.PaintControl

  nsDialogs::Show
FunctionEnd

Function un.OnConfirmClick
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 $0
FunctionEnd

Function un.InstFilesShow
  Call un.HideLegacyChrome
  FindWindow $0 "#32770" "" $HWNDPARENT
  ${If} $0 != 0
    System::Call 'user32::SetWindowPos(p r0, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x0014)'
    ${If} $IsDark == 1
      SetCtlColors $0 ${DARK_INK} ${DARK_BG}
    ${Else}
      SetCtlColors $0 ${LIGHT_INK} ${LIGHT_BG}
    ${EndIf}
    GetDlgItem $1 $0 1016
    ShowWindow $1 ${SW_HIDE}
    GetDlgItem $1 $0 1027
    ShowWindow $1 ${SW_HIDE}
    GetDlgItem $1 $0 1037
    ShowWindow $1 ${SW_HIDE}

    GetDlgItem $1 $0 1006
    Push 32
    Call un.ScalePx
    Pop $R4
    IntOp $R5 $ClientW - $R4
    IntOp $R5 $R5 - $R4
    Push 146
    Call un.ScalePx
    Pop $R3
    Push 26
    Call un.ScalePx
    Pop $R6
    System::Call 'user32::SetWindowPos(p r1, p 0, i $R4, i $R3, i $R5, i $R6, i 0x0014)'
    SendMessage $1 ${WM_SETFONT} $hFontSub 0
    System::Call 'user32::SetWindowLongW(p r1, i -16, i 0x50000181)'
    Push 0
    Push $1
    Call un.PaintControl

    GetDlgItem $1 $0 1004
    Push 64
    Call un.ScalePx
    Pop $R4
    IntOp $R5 $ClientW - $R4
    IntOp $R5 $R5 - $R4
    Push 186
    Call un.ScalePx
    Pop $R3
    Push 8
    Call un.ScalePx
    Pop $R6
    System::Call 'user32::SetWindowPos(p r1, p 0, i $R4, i $R3, i $R5, i $R6, i 0x0014)'
    System::Call 'uxtheme::SetWindowTheme(p r1, w "", w "")'
    ${If} $IsDark == 1
      SendMessage $1 0x0409 0 0x00FFC24C
      SendMessage $1 0x2001 0 0x003F3533
    ${Else}
      SendMessage $1 0x0409 0 0x00C06700
      SendMessage $1 0x2001 0 0x00E2D9D5
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.DonePageCreate
  StrCpy $InstallFinished 1
  Call un.HideLegacyChrome
  nsDialogs::Create 1018
  Pop $Dialog
  ${If} $Dialog == error
    Abort
  ${EndIf}
  System::Call 'user32::SetWindowPos(p $Dialog, p 0, i 0, i 0, i $ClientW, i $ClientH, i 0x0014)'
  ${If} $IsDark == 1
    SetCtlColors $Dialog ${DARK_INK} ${DARK_BG}
  ${Else}
    SetCtlColors $Dialog ${LIGHT_INK} ${LIGHT_BG}
  ${EndIf}

  Push 64
  Call un.ScalePx
  Pop $R1
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 46
  Call un.ScalePx
  Pop $R3
  ${NSD_CreateIcon} $R2 $R3 $R1 $R1 ""
  Pop $hIconImg
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\app.ico", i ${IMAGE_ICON}, i $R1, i $R1, i ${LR_LOADFROMFILE}) p.r0'
  ${If} $0 != 0
    SendMessage $hIconImg ${STM_SETIMAGE} ${IMAGE_ICON} $0
  ${EndIf}

  Push 24
  Call un.ScalePx
  Pop $R4
  IntOp $R5 $ClientW - $R4
  IntOp $R5 $R5 - $R4

  Push 126
  Call un.ScalePx
  Pop $R3
  Push 38
  Call un.ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "卸载完成"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontTitle 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 0
  Push $0
  Call un.PaintControl

  Push 170
  Call un.ScalePx
  Pop $R3
  Push 22
  Call un.ScalePx
  Pop $R6
  ${NSD_CreateLabel} $R4 $R3 $R5 $R6 "${APP_NAME} 已从您的电脑移除"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $hFontSub 0
  System::Call 'user32::SetWindowLongW(p r0, i -16, i 0x50000181)'
  Push 1
  Push $0
  Call un.PaintControl

  Push 184
  Call un.ScalePx
  Pop $R1
  Push 42
  Call un.ScalePx
  Pop $R6
  IntOp $R2 $ClientW - $R1
  IntOp $R2 $R2 / 2
  Push 224
  Call un.ScalePx
  Pop $R3
  ${NSD_CreateButton} $R2 $R3 $R1 $R6 "完成"
  Pop $hBtnLaunch
  SendMessage $hBtnLaunch ${WM_SETFONT} $hFontBtn 0
  Push $hBtnLaunch
  Call un.StylePrimaryButton
  ${NSD_OnClick} $hBtnLaunch un.OnDoneClick
  GetFunctionAddress $0 un.EnableDoneClose
  nsDialogs::CreateTimer $0 50

  nsDialogs::Show
FunctionEnd

Function un.OnDoneClick
  GetDlgItem $0 $HWNDPARENT 1
  EnableWindow $0 1
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 $0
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
    Quit
  ${EndIf}
FunctionEnd
