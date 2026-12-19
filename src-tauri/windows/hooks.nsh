!define KOTOBA_CLEANUP "${__FILEDIR__}\Uninstall.ps1"

!macro KotobaCleanup
  InitPluginsDir
  File "/oname=$PLUGINSDIR\Uninstall.ps1" "${KOTOBA_CLEANUP}"
  retryCleanup:
  nsExec::ExecToStack '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\Uninstall.ps1" -Root "$INSTDIR" -Mode $R9'
  Pop $R8
  Pop $R7
  ${If} $R8 != 0
    DetailPrint "$R7"
    MessageBox MB_RETRYCANCEL|MB_ICONSTOP "KotobaLive: $R7$\r$\n请关闭程序和更新器，检查目录权限后重试。 / Close the app and updater and check permissions." /SD IDCANCEL IDRETRY retryCleanup
    SetErrorLevel 1
    Abort
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  StrCpy $R9 Install
  !insertmacro KotobaCleanup
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $R9 Normal
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
  ${AndIf} $PassiveMode <> 1
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONEXCLAMATION "完全卸载将永久删除模型、CUDA 组件、配置、学习记录和缓存。继续吗？$\r$\nPermanently delete models, CUDA, settings, study history and cache?" /SD IDNO IDYES confirmed
    SetErrorLevel 1
    Abort
    confirmed:
    StrCpy $R9 Full
  ${EndIf}
  ; Suppress Tauri's recursive deletion of both profile roots.
  StrCpy $DeleteAppDataCheckboxState 0
  !insertmacro KotobaCleanup
  ${If} $R9 == Full
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
  ${EndIf}
!macroend
