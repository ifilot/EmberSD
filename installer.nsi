Unicode true
Name "EmberSD"
OutFile "dist\EmberSD-Setup.exe"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\EmberSD"
Icon "assets\ember.ico"
UninstallIcon "assets\ember.ico"
SetCompressor /SOLID lzma
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\EmberSD"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
Section
  SetOutPath "$INSTDIR"
  File "dist\EmberSD.exe"
  File "LICENSE"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\EmberSD.lnk" "$INSTDIR\EmberSD.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "EmberSD"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\EmberSD.exe"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
SectionEnd
Section "Uninstall"
  Delete "$SMPROGRAMS\EmberSD.lnk"
  Delete "$INSTDIR\EmberSD.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${KEY}"
SectionEnd
