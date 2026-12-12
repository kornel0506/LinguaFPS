Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

Name "LinguaFPS"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\LinguaFPS"
InstallDirRegKey HKCU "Software\LinguaFPS" "InstallDir"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "LinguaFPS"
VIAddVersionKey "FileDescription" "LinguaFPS Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "PushFPS and Veyra contributors (GPL-3.0)."

!define MUI_ABORTWARNING
!define MUI_ICON "${APP_ICON}"
!define MUI_UNICON "${APP_ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\LinguaFPS.exe"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Hungarian"
!insertmacro MUI_LANGUAGE "English"

Var SmokeTest
Var UpdateStage

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "LinguaFPS requires 64-bit Windows."
    Abort
  ${EndIf}
  SetRegView 64
  ReadRegStr $0 HKCU "Software\LinguaFPS" "InstallDir"
  ${If} $0 != ""
  ${AndIf} $INSTDIR == "$LOCALAPPDATA\Programs\LinguaFPS"
    StrCpy $INSTDIR $0
  ${EndIf}
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/UPDATESTAGE" $1
  ${IfNot} ${Errors}
    StrCpy $UpdateStage "1"
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "/SMOKETEST" $1
  ${IfNot} ${Errors}
    StrCpy $SmokeTest "1"
  ${EndIf}
FunctionEnd

Section
  SetShellVarContext current
  SetOverwrite on
  !include "${INSTALL_MANIFEST}"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  FileOpen $0 "$INSTDIR\.linguafps-install" w
  FileWrite $0 "${VERSION}"
  FileClose $0
  ${If} $UpdateStage == "1"
    Return
  ${EndIf}
  ${If} $SmokeTest != "1"
    CreateDirectory "$SMPROGRAMS\LinguaFPS"
    CreateShortcut "$SMPROGRAMS\LinguaFPS\LinguaFPS.lnk" "$INSTDIR\LinguaFPS.exe"
    WriteRegStr HKCU "Software\LinguaFPS" "InstallDir" "$INSTDIR"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "DisplayName" "LinguaFPS"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "DisplayIcon" "$INSTDIR\LinguaFPS.exe"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "NoModify" 1
    WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS" "NoRepair" 1
  ${Else}
    FileOpen $0 "$INSTDIR\.smoke-install" w
    FileClose $0
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  IfFileExists "$INSTDIR\.smoke-install" smoke_cleanup
  Delete "$SMPROGRAMS\LinguaFPS\LinguaFPS.lnk"
  RMDir "$SMPROGRAMS\LinguaFPS"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS"
  DeleteRegKey HKCU "Software\LinguaFPS"
  smoke_cleanup:
  Delete "$INSTDIR\.smoke-install"
  Delete "$INSTDIR\.linguafps-install"
  !include "${UNINSTALL_MANIFEST}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
