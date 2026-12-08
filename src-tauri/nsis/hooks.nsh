; DroidDock ships its own adb inside the install directory and starts a daemon
; from it. That daemon outlives the GUI, so adb.exe, AdbWinApi.dll and
; AdbWinUsbApi.dll stay loaded and the installer cannot overwrite them, failing
; with "Error opening file for writing". Stop the app and every process whose
; image lives under $INSTDIR before files are copied or removed.
;
; Only images under the install directory are matched, so an adb server started
; from the Android SDK keeps running.

!macro DroidDockWriteStopScript
  ; `$$` is NSIS for a literal `$`, so the PowerShell `$_` and `$root` reach the
  ; script intact while `$INSTDIR` is expanded here, at compile time.
  FileOpen $9 "$TEMP\droiddock-stop.ps1" w
  FileWrite $9 '$$root = "$INSTDIR" + "\"; Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.StartsWith($$root, "OrdinalIgnoreCase") } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }'
  FileClose $9
!macroend

!macro DroidDockStopInstalledProcesses
  Push $9

  ; The GUI goes first: it would otherwise respawn its adb daemon mid-install.
  nsExec::ExecToLog 'taskkill /F /IM droiddock.exe'
  Pop $0

  ; A path filter is not expressible in taskkill, so the matching runs in
  ; PowerShell. It is written to a script file rather than passed with -Command
  ; to keep the quoting readable across NSIS, cmd and PowerShell.
  !insertmacro DroidDockWriteStopScript
  nsExec::ExecToLog 'powershell -NoProfile -ExecutionPolicy Bypass -File "$TEMP\droiddock-stop.ps1"'
  Pop $0
  Delete "$TEMP\droiddock-stop.ps1"

  ; Let Windows drop the image handles before the copy starts.
  Sleep 500

  Pop $9
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro DroidDockStopInstalledProcesses
!macroend

; Uninstall hits the same lock: a running daemon keeps the DLLs busy and they
; cannot be deleted.
!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro DroidDockStopInstalledProcesses
!macroend
