#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds vbash.exe in the VM as the GitHub workflow does: vm/build.sh [COMMIT]
# Without a commit it sends the working tree (tracked and untracked files, not ignored ones). The build
# lands in C:\vbash\target, which stays between runs. It is copied back with the examples and LICENSE to
# build/vbash-windows-x64/, GStreamer and the Visual C++ runtime are bundled beside it (packaging/gst_bundle.py),
# and the whole is zipped as build/vbash-windows-x64.zip, like the CI artifact, and unpacked in C:\vbash\bundle.
# Inno Setup then makes the installer build/vbash-VERSION-windows-x64-setup.exe from that bundle.
set -euo pipefail
. "$(dirname "$0")/common.sh"
cd "$VM_HERE/.."

tarball=$VM_DIR/src.tar
if [ $# -gt 0 ]; then
    git archive --format=tar -o "$tarball" "$1"
else
    # A tracked file deleted from the working tree is still in the index; tar would fail on it.
    git ls-files -z -co --exclude-standard | while IFS= read -r -d '' file; do
        if [ -e "$file" ] || [ -L "$file" ]; then printf '%s\0' "$file"; fi
    done | tar --null -T - -cf "$tarball"
fi
vm_scp "$tarball" "$VM_USER@127.0.0.1:C:/vbash/src.tar"
vm_ssh 'Remove-Item -Recurse -Force C:\vbash\src -ErrorAction SilentlyContinue
New-Item -ItemType Directory C:\vbash\src | Out-Null
# -m: files get the current time, so cargo rebuilds our crates even when the sent files are older than the last build.
tar -xmf C:\vbash\src.tar -C C:\vbash\src
cmd /c "cd /d C:\vbash\src && set CARGO_TARGET_DIR=C:\vbash\target&& cargo build --locked --release -p vbash 2>&1"
exit $LASTEXITCODE'

out=build/vbash-windows-x64
rm -rf "$out"
mkdir -p "$out"
vm_scp "$VM_USER@127.0.0.1:C:/vbash/target/release/vbash.exe" "$out/"
chmod 755 "$out/vbash.exe"
tar -xf "$tarball" -C "$out" examples LICENSE
# GStreamer's DLLs, the plugins vbash uses and the Visual C++ runtime, copied from the VM once.
gst=build/gstreamer-msvc
if [ ! -e "$gst/complete" ]; then
    rm -rf "$gst"
    mkdir -p "$gst"
    python3 packaging/gst_bundle.py windows --list > "$VM_DIR/gst-plugins.txt"
    vm_scp "$VM_DIR/gst-plugins.txt" "$VM_USER@127.0.0.1:C:/vbash/"
    vm_ssh 'cd C:\gstreamer
$files = (Get-ChildItem bin\*.dll | % { "bin/" + $_.Name }) + (Get-Content C:\vbash\gst-plugins.txt) + "libexec" + "share/licenses"
Set-Content -Encoding ascii C:\vbash\gst-files.txt $files
Remove-Item -Recurse -Force C:\vbash\crt -ErrorAction SilentlyContinue
$crt = Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\*\VC\Redist\MSVC\14.*\x64\Microsoft.VC14*.CRT" | Select -Last 1
Copy-Item -Recurse $crt.FullName C:\vbash\crt
cmd /c "tar -cf C:\vbash\gst.tar -T C:\vbash\gst-files.txt 2>&1"
if ($LASTEXITCODE) { exit $LASTEXITCODE }
cmd /c "tar -cf C:\vbash\crt.tar -C C:\vbash crt 2>&1"
exit $LASTEXITCODE'
    for part in gst crt; do
        vm_scp "$VM_USER@127.0.0.1:C:/vbash/$part.tar" "$VM_DIR/$part.tar"
        tar -xf "$VM_DIR/$part.tar" -C "$gst"
        rm -f "$VM_DIR/$part.tar"
    done
    touch "$gst/complete"
fi
python3 packaging/gst_bundle.py windows "$out/vbash.exe" --gst "$gst" --crt "$gst/crt"
# The zip matches the CI artifact: vbash.exe, its DLLs, lib/, licenses/ and examples/ at the top level.
rm -f "$out.tmp.zip"
(cd "$out" && zip -qr ../vbash-windows-x64.tmp.zip .)
mv -f "$out.tmp.zip" "$out.zip"
# vm/smoke.sh runs this bundle from C:\vbash\bundle.
vm_scp "$out.zip" "$VM_USER@127.0.0.1:C:/vbash/bundle.zip"
if [ $# -gt 0 ]; then
    version=$(tar -xOf "$tarball" crates/app/Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)
else
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)
fi
setup=vbash-$version-windows-x64-setup.exe
vm_ssh "Remove-Item -Recurse -Force C:\\vbash\\bundle, C:\\vbash\\$setup -ErrorAction SilentlyContinue
Expand-Archive C:\\vbash\\bundle.zip C:\\vbash\\bundle
cmd /c '\"C:\\Program Files\\Inno Setup 7\\ISCC.exe\" /Q /DVersion=$version /DSource=C:\\vbash\\bundle /DOutput=C:\\vbash C:\\vbash\\src\\packaging\\windows\\vbash.iss 2>&1'
exit \$LASTEXITCODE"
vm_scp "$VM_USER@127.0.0.1:C:/vbash/$setup" build/
echo "Windows build: $out/vbash.exe with GStreamer, packaged as $out.zip (unpacked in the VM at C:\\vbash\\bundle)"
echo "Installer: build/$setup"
