; Puts `loors` on the user's PATH. The app is a window application, which a console neither waits
; for nor reads an exit code from; a batch file does both, so the PATH entry is a folder holding
; only loors.cmd. PowerShell edits PATH because NSIS strings truncate long values.

!macro LOORS_EDIT_PATH ADD
  System::Call 'Kernel32::SetEnvironmentVariable(t "LOORS_BIN", t "$INSTDIR\bin")'
  System::Call 'Kernel32::SetEnvironmentVariable(t "LOORS_ADD", t "${ADD}")'
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "$$k = Get-Item 'HKCU:\Environment'; $$old = $$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$new = @($$old -split ';' | Where-Object { $$_ -and $$_ -ne $$env:LOORS_BIN }); if ($$env:LOORS_ADD -eq '1') { $$new += $$env:LOORS_BIN }; Set-ItemProperty -Path 'HKCU:\Environment' -Name Path -Value ($$new -join ';') -Type ExpandString"`
  Pop $0
  ; Tell running programs that the environment changed.
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_POSTINSTALL
  CreateDirectory "$INSTDIR\bin"
  FileOpen $0 "$INSTDIR\bin\loors.cmd" w
  FileWrite $0 '@"%~dp0..\loors.exe" %*$\r$\n'
  FileClose $0
  !insertmacro LOORS_EDIT_PATH "1"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro LOORS_EDIT_PATH "0"
  Delete "$INSTDIR\bin\loors.cmd"
  RMDir "$INSTDIR\bin"
!macroend
