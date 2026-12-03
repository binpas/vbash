# SPDX-License-Identifier: GPL-3.0-only
# Installs the vbash Windows toolchain in the VM, matching the GitHub workflow: Visual Studio Build Tools
# (MSVC, Windows SDK with fxc.exe), Rust stable (MSVC), GStreamer 1.28.9 MSVC with development files, and
# Inno Setup 7 for the installer.
# Safe to run again: finished parts are skipped.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$downloads = 'C:\vbash\downloads'
New-Item -ItemType Directory -Force $downloads | Out-Null

# Builds churn through thousands of files; scanning them makes cargo several times slower.
Add-MpPreference -ExclusionPath 'C:\vbash', "$env:USERPROFILE\.cargo", "$env:USERPROFILE\.rustup", 'C:\gstreamer'

function Fetch($url, $name) {
    $file = Join-Path $downloads $name
    if (-not (Test-Path $file)) { Invoke-WebRequest $url -OutFile $file }
    $file
}

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$hasMsvc = (Test-Path $vswhere) -and (& $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
if (-not $hasMsvc) {
    "Installing Visual Studio Build Tools (C++)"
    $installer = Fetch 'https://aka.ms/vs/17/release/vs_BuildTools.exe' 'vs_BuildTools.exe'
    $run = Start-Process $installer -Wait -PassThru -ArgumentList '--quiet', '--wait', '--norestart', '--nocache',
        '--add', 'Microsoft.VisualStudio.Workload.VCTools', '--includeRecommended'
    if ($run.ExitCode -notin 0, 3010) { throw "Build Tools installer exited with $($run.ExitCode)" }
}

if (-not (Test-Path "$env:USERPROFILE\.cargo\bin\cargo.exe")) {
    "Installing Rust"
    $rustup = Fetch 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe' 'rustup-init.exe'
    & $rustup -y --profile minimal --default-toolchain stable --default-host x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw "rustup-init exited with $LASTEXITCODE" }
}

$gstVersion = '1.28.9'
if (-not (Test-Path 'C:\gstreamer\bin\pkg-config.exe')) {
    "Installing GStreamer $gstVersion"
    $gst = Fetch "https://gstreamer.freedesktop.org/data/pkg/windows/$gstVersion/msvc/gstreamer-1.0-msvc-x86_64-$gstVersion.exe" "gstreamer-$gstVersion.exe"
    Start-Process $gst -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/ALLUSERS', '/TYPE=devel', '/DIR=C:\gstreamer'
    if (-not (Test-Path 'C:\gstreamer\bin\pkg-config.exe')) { throw 'GStreamer did not install' }
}
$machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
if ($machinePath -notlike '*C:\gstreamer\bin*') {
    [Environment]::SetEnvironmentVariable('Path', "$machinePath;C:\gstreamer\bin", 'Machine')
}
[Environment]::SetEnvironmentVariable('PKG_CONFIG_PATH', 'C:\gstreamer\lib\pkgconfig', 'Machine')

$iscc = "$env:ProgramFiles\Inno Setup 7\ISCC.exe"
if (-not (Test-Path $iscc)) {
    "Installing Inno Setup"
    $inno = Fetch 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe' 'innosetup-7.1.1-x64.exe'
    Start-Process $inno -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/ALLUSERS'
    if (-not (Test-Path $iscc)) { throw "Inno Setup did not install $iscc" }
}
"Provisioned"
