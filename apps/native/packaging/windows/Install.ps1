# Installs this Powermove folder for the current user (no administrator):
# copies it to %LOCALAPPDATA%\Programs\Powermove, adds Powermove to the
# Start menu and to Settings > Apps > Installed apps (with Uninstall.ps1 as
# its uninstaller), and opens powermove:// links with it. Run it from the unpacked folder:
#
#   powershell -ExecutionPolicy Bypass -File Install.ps1
param([switch]$Desktop)  # also a desktop shortcut
$ErrorActionPreference = "Stop"
$from = $PSScriptRoot
$to = Join-Path $env:LOCALAPPDATA "Programs\Powermove"
$exe = Join-Path $to "bin\powermove-native.exe"

if (Get-Process powermove-native -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }) {
  throw "Powermove is running from $to; quit it, then install again."
}
if ((Resolve-Path $from).Path -ne $to) {
  if (Test-Path $to) { Remove-Item -Recurse -Force $to }
  New-Item -ItemType Directory -Force $to | Out-Null
  Copy-Item -Recurse (Join-Path $from "*") $to
}

$shell = New-Object -ComObject WScript.Shell
$places = @([Environment]::GetFolderPath("Programs"))
if ($Desktop) { $places += [Environment]::GetFolderPath("Desktop") }
foreach ($place in $places) {
  $link = $shell.CreateShortcut((Join-Path $place "Powermove.lnk"))
  $link.TargetPath = $exe
  $link.WorkingDirectory = Join-Path $to "bin"
  $link.IconLocation = "$exe,0"
  $link.Description = "Powermove"
  $link.Save()
}

# powermove:// links (the browser's sign-in and billing returns) open the
# app, which hands them to the Powermove already running.
$scheme = "HKCU:\Software\Classes\powermove"
New-Item -Force "$scheme\shell\open\command" | Out-Null
Set-ItemProperty $scheme "(default)" "URL:Powermove"
Set-ItemProperty $scheme "URL Protocol" ""
New-Item -Force "$scheme\DefaultIcon" | Out-Null
Set-ItemProperty "$scheme\DefaultIcon" "(default)" "$exe,0"
Set-ItemProperty "$scheme\shell\open\command" "(default)" "`"$exe`" `"%1`""

$version = (Get-Item $exe).VersionInfo.ProductVersion
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Powermove"
New-Item -Force $key | Out-Null
$size = [int]((Get-ChildItem -Recurse $to | Measure-Object -Sum Length).Sum / 1KB)
$values = @{
  DisplayName = "Powermove"
  DisplayVersion = "$version"
  DisplayIcon = "$exe,0"
  InstallLocation = $to
  UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$to\Uninstall.ps1`""
}
foreach ($name in $values.Keys) { Set-ItemProperty $key $name $values[$name] }
Set-ItemProperty $key EstimatedSize $size -Type DWord
Set-ItemProperty $key NoModify 1 -Type DWord
Set-ItemProperty $key NoRepair 1 -Type DWord
"Installed Powermove $version in $to"
