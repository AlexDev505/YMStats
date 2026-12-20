LangString DaemonAutostartFailed 1049 "Не удалось добавить фоновый сбор в автозагрузку."
LangString DaemonAutostartFailed 1033 "Could not add the background collector to Windows startup."
LangString un.DaemonAutostartRemovalFailed 1049 "Не удалось удалить ярлык фонового сбора из автозагрузки."
LangString un.DaemonAutostartRemovalFailed 1033 "Could not remove the background collector from Windows startup."

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\ym-stats-daemon.exe" "YM Stats Collector"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $UpdateMode = 1
    ${If} ${FileExists} "$SMSTARTUP\YM Stats Collector.lnk"
      ExecShell "open" "$SMSTARTUP\YM Stats Collector.lnk"
    ${EndIf}
  ${Else}
    nsExec::ExecToLog '"$INSTDIR\ym-stats-daemon.exe" autostart enable'
    Pop $0
    ${If} $0 != 0
      IfSilent +2
      MessageBox MB_OK|MB_ICONSTOP "$(DaemonAutostartFailed)"
      SetErrorLevel 1
      Abort "$(DaemonAutostartFailed)"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\ym-stats-daemon.exe" "YM Stats Collector"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ; Keep the shortcut name in sync with src/daemon/autostart_windows.rs.
    !insertmacro IsShortcutTarget "$SMSTARTUP\YM Stats Collector.lnk" "$INSTDIR\ym-stats-daemon.exe"
    Pop $0
    ${If} $0 = 1
      Delete "$SMSTARTUP\YM Stats Collector.lnk"
      ${If} ${FileExists} "$SMSTARTUP\YM Stats Collector.lnk"
        IfSilent +2
        MessageBox MB_OK|MB_ICONSTOP "$(un.DaemonAutostartRemovalFailed)"
        SetErrorLevel 1
        Abort "$(un.DaemonAutostartRemovalFailed)"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend
