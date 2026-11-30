Unicode true
Name "Sable Test Quest"
OutFile "..\setup_sable_test_quest_1.0.exe"
InstallDir "$PROGRAMFILES\Sable Test Quest"
RequestExecutionLevel user
SilentInstall silent
VIProductVersion "1.0.0.0"
VIAddVersionKey "ProductName" "Sable Test Quest"
VIAddVersionKey "FileVersion" "1.0.0.0"
VIAddVersionKey "FileDescription" "Sable Test Quest Setup"
Section
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File "Game.exe"
  SetOutPath "$INSTDIR\Tools"
  File "tool.exe"
  SetOutPath "$INSTDIR\_CommonRedist"
  File "vcredist_x64.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateDirectory "$SMPROGRAMS\Sable Test Quest"
  CreateShortCut "$SMPROGRAMS\Sable Test Quest\Sable Test Quest.lnk" "$INSTDIR\Game.exe" "-windowed -lang en"
  CreateShortCut "$SMPROGRAMS\Sable Test Quest\Uninstall.lnk" "$INSTDIR\uninstall.exe"
  CreateShortCut "$DESKTOP\Sable Test Quest.lnk" "$INSTDIR\Game.exe" "-windowed -lang en"
SectionEnd
Section "Uninstall"
  Delete "$INSTDIR\uninstall.exe"
SectionEnd
