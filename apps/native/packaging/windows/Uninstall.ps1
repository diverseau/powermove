# Removes the per-user install Install.ps1 made: the program folder, its
# shortcuts, its Installed apps entry and its powermove:// links. Projects, settings and the
# profile stay where they are.
$ErrorActionPreference = "Stop"
$to = Join-Path $env:LOCALAPPDATA "Programs\Powermove"
$exe = Join-Path $to "bin\powermove-native.exe"
if (Get-Process powermove-native -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }) {
  throw "Powermove is running; quit it, then uninstall again."
}
foreach ($place in [Environment]::GetFolderPath("Programs"), [Environment]::GetFolderPath("Desktop")) {
  $link = Join-Path $place "Powermove.lnk"
  if (Test-Path $link) { Remove-Item -Force $link }
}
Remove-Item -Recurse -Force "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Powermove" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "HKCU:\Software\Classes\powermove" -ErrorAction SilentlyContinue
# This script lives in the folder it removes: the folder goes once it ends.
$cleanup = "Start-Sleep -Seconds 1; Remove-Item -Recurse -Force '$to'"
Start-Process powershell.exe -WindowStyle Hidden -ArgumentList "-NoProfile", "-Command", $cleanup
"Uninstalled Powermove"
