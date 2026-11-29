# Packages Powermove for Windows into a folder (and optionally a zip):
#
#   Powermove\bin\powermove-native.exe   the app, its helpers and their DLLs
#   Powermove\Resources\                 what a macOS bundle keeps in Resources
#   Powermove\Install.ps1                a per-user install with a Start menu
#                                        entry and an Apps & features entry
#
# The layout mirrors Contents/MacOS and Contents/Resources: the app starts
# its helpers from beside itself and reads `..\Resources` (transcription's
# runtime, an agent's bundled runtimes), so nothing changes in the code.
#
#   apps/native/packaging/package-windows.ps1 [-Build] [-Features telemetry]
#       [-TargetDir apps/native/target-release] [-Out dist] [-Zip]
#
# It only builds and copies: it signs nothing, publishes nothing and makes
# no release.
param(
  [switch]$Build,                 # build the three binaries first (release)
  [string]$Features = "",         # the app's cargo features (a release's: telemetry,pm-agents/require-core)
  [string]$TargetDir = "",        # CARGO_TARGET_DIR (default apps/native/target-release)
  [string]$Out = "",              # the folder Powermove\ goes in (default apps/native/dist)
  [switch]$Zip                    # also Powermove-<version>-windows-x64.zip beside it
)
$ErrorActionPreference = "Stop"
$native = Split-Path -Parent $PSScriptRoot
if (-not $TargetDir) { $TargetDir = Join-Path $native "target-release" }
if (-not $Out) { $Out = Join-Path $native "dist" }
$bundle = Join-Path $native "bundle"

if ($Build) {
  $env:CARGO_TARGET_DIR = $TargetDir
  Push-Location $native
  try {
    $app = @("build", "--locked", "--release", "-p", "pm-native-app", "--bin", "powermove-native")
    if ($Features) { $app += @("--features", $Features) }
    cargo @app; if ($LASTEXITCODE) { throw "the app did not build" }
    cargo build --locked --release -p pm-runtime-v8 --bin pm-store-helper
    if ($LASTEXITCODE) { throw "pm-store-helper did not build" }
    cargo build --locked --release -p pm-glsl --bin pm-glsl-compiler
    if ($LASTEXITCODE) { throw "pm-glsl-compiler did not build" }
  } finally { Pop-Location }
}

$built = Join-Path $TargetDir "release"
$exe = Join-Path $built "powermove-native.exe"
if (-not (Test-Path $exe)) { throw "no ${exe}: build it (-Build) or name the target folder (-TargetDir)" }
$version = (Get-Item $exe).VersionInfo.ProductVersion
if (-not $version) { $version = "0.1.0" }

$root = Join-Path $Out "Powermove"
if (Test-Path $root) { Remove-Item -Recurse -Force $root }
$bin = New-Item -ItemType Directory -Force (Join-Path $root "bin")
$resources = New-Item -ItemType Directory -Force (Join-Path $root "Resources")

Copy-Item $exe $bin
# The app starts these by path; without the shader compiler no effect draws.
foreach ($helper in "pm-glsl-compiler", "pm-store-helper") {
  $path = Join-Path $built "$helper.exe"
  if (Test-Path $path) { Copy-Item $path $bin }
  else { Write-Warning "$helper.exe is missing from $built; effects or Store extensions won't work (build with -Build)." }
}
# FFmpeg's and DXC's DLLs, which the builds put beside the executables.
Get-ChildItem $built -Filter *.dll | Copy-Item -Destination $bin

# Agent notifications' sound, the About window's notices and the licences
# of what they name.
Copy-Item (Join-Path $bundle "little-victory-deep.wav") $resources
Copy-Item (Join-Path $bundle "Credits.rtf") $resources
Copy-Item (Join-Path $bundle "Distortion Waves License.txt") $resources
Copy-Item (Join-Path $native "crates\shell\icons\pierre\LICENSE") (Join-Path $resources "Pierre Icons License.txt")
# Speech to text (Captions, Transcription): transcribe.cpp's runtime folder,
# named by PM_TRANSCRIBE_RUNTIME as for a macOS bundle.
$transcribe = $env:PM_TRANSCRIBE_RUNTIME
if ($transcribe -and (Test-Path (Join-Path $transcribe "contract.json"))) {
  $to = New-Item -ItemType Directory -Force (Join-Path $resources "transcribe")
  Copy-Item (Join-Path $transcribe "contract.json") $to
  Get-ChildItem $transcribe -Filter *.dll | Copy-Item -Destination $to
} else {
  Write-Warning "PM_TRANSCRIBE_RUNTIME is unset; Generate Captions will say its runtime is missing."
}

Copy-Item (Join-Path $PSScriptRoot "windows\Install.ps1") $root
Copy-Item (Join-Path $PSScriptRoot "windows\Uninstall.ps1") $root

if ($Zip) {
  $archive = Join-Path $Out "Powermove-$version-windows-x64.zip"
  if (Test-Path $archive) { Remove-Item -Force $archive }
  Compress-Archive -Path $root -DestinationPath $archive
  $archive
}
$root
