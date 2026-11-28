# Fetches the engine's native dependencies on Windows into
# %LOCALAPPDATA%\powermove-engine, where the build scripts look for them:
#   ffmpeg\  FFmpeg 9.1 LGPL shared (pm-media links its import libraries and
#            copies the DLLs beside the binaries)
#   vcpkg\   dav1d, OpenEXR, TurboJPEG and their codecs, static against the
#            dynamic CRT (x64-windows-static-md)
#   dxc\     DXC, so DirectX 12 compiles naga's HLSL (pm-gpu)
# Needs git and the Visual Studio C++ build tools (with clang for bindgen:
# set LIBCLANG_PATH to its bin directory). Rerunning skips what is present.

param(
    [string]$Root = (Join-Path $env:LOCALAPPDATA 'powermove-engine')
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$FfmpegUrl = 'https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-28-13-45/ffmpeg-n9.1-6-gb2efecda3d-win64-lgpl-shared-9.1.zip'
$FfmpegSha = '6f49b60e721ad45d90c850c38319a57b1ba3559472074bf95278a35b18ed688a'
$DxcUrl = 'https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.9.2609/dxc_2026_09_29.zip'
$DxcSha = 'ad31b1fc8443175d204f77a611fdb3ef2ec42759bdc2f1167368de24a4a7e7f1'
$VcpkgCommit = 'ba33ef1a2fb3c6519e819cd767bb8fd1677f1323'
$VcpkgPorts = 'dav1d', 'openexr', 'libjpeg-turbo[turbojpeg]', 'zstd', 'libdeflate', 'openjph', 'libspng', 'zlib'
$Triplet = 'x64-windows-static-md'

function Get-Verified([string]$Url, [string]$Sha, [string]$Zip) {
    if (-not (Test-Path $Zip) -or (Get-FileHash $Zip -Algorithm SHA256).Hash -ne $Sha) {
        Write-Host "Downloading $Url"
        New-Item -ItemType Directory -Force (Split-Path $Zip) | Out-Null
        Invoke-WebRequest $Url -OutFile $Zip
        $got = (Get-FileHash $Zip -Algorithm SHA256).Hash
        if ($got -ne $Sha) { throw "$Zip has sha256 $got, expected $Sha" }
    }
}

New-Item -ItemType Directory -Force $Root | Out-Null
$dl = Join-Path $Root 'dl'

# FFmpeg: the archive holds one top-level directory; its contents become ffmpeg\.
$ffmpeg = Join-Path $Root 'ffmpeg'
if (-not (Test-Path (Join-Path $ffmpeg 'lib\avcodec.lib'))) {
    $zip = Join-Path $dl 'ff.zip'
    Get-Verified $FfmpegUrl $FfmpegSha $zip
    $tmp = Join-Path $dl 'ff'
    if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
    Expand-Archive $zip $tmp
    $inner = Get-ChildItem $tmp -Directory | Select-Object -First 1
    if (Test-Path $ffmpeg) { Remove-Item -Recurse -Force $ffmpeg }
    Move-Item $inner.FullName $ffmpeg
    Remove-Item -Recurse -Force $tmp
}

# DXC
$dxc = Join-Path $Root 'dxc'
if (-not (Test-Path (Join-Path $dxc 'bin\x64\dxcompiler.dll'))) {
    $zip = Join-Path $dl 'dxc\dxc.zip'
    Get-Verified $DxcUrl $DxcSha $zip
    if (Test-Path $dxc) { Remove-Item -Recurse -Force $dxc }
    Expand-Archive $zip $dxc
}

# vcpkg, pinned to the commit the libraries were built from.
$vcpkg = Join-Path $Root 'vcpkg'
if (-not (Test-Path (Join-Path $vcpkg '.git'))) {
    git clone https://github.com/microsoft/vcpkg.git $vcpkg
    if ($LASTEXITCODE) { throw 'git clone failed' }
}
git -C $vcpkg fetch --quiet origin $VcpkgCommit
git -C $vcpkg checkout --quiet $VcpkgCommit
if ($LASTEXITCODE) { throw "vcpkg checkout of $VcpkgCommit failed" }
if (-not (Test-Path (Join-Path $vcpkg 'vcpkg.exe'))) {
    & (Join-Path $vcpkg 'bootstrap-vcpkg.bat') -disableMetrics
    if ($LASTEXITCODE) { throw 'vcpkg bootstrap failed' }
}
& (Join-Path $vcpkg 'vcpkg.exe') install --triplet $Triplet @VcpkgPorts
if ($LASTEXITCODE) { throw 'vcpkg install failed' }

Write-Host "Native dependencies are in $Root"
if (-not $env:LIBCLANG_PATH) {
    Write-Host 'Set LIBCLANG_PATH to the Visual Studio LLVM bin directory (VC\Tools\Llvm\x64\bin) for bindgen.'
}
