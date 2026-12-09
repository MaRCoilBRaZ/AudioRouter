; Installer hooks for Audio Router (bundle > windows > nsis > installerHooks).
;
; Audio Router changes Windows audio settings while it runs: it makes CABLE Input the default
; output while Listen Together is on, and it turns VB-CABLE off while Listen Together is off.
; These hooks make sure those settings are put back before files are replaced or removed.

!macro NSIS_HOOK_PREINSTALL
  ; Close a running copy the clean way (Listen Together off, previous output back) instead of
  ; letting the installer end the process.
  IfFileExists "$INSTDIR\${MAINBINARYNAME}.exe" 0 +2
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --quit'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Not when an update replaces the app: the new version takes over the settings.
  ${If} $UpdateMode <> 1
    ; Closes Audio Router if it runs, turns VB-CABLE back on and restores the previous
    ; default output if a crash left it on CABLE Input.
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall-cleanup'
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; "Delete the application data" also removes Audio Router's settings and logs, which live
  ; in %APPDATA%\AudioRouter rather than in the folder named after the bundle identifier.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    RmDir /r "$APPDATA\AudioRouter"
  ${EndIf}
!macroend
