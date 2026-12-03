#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds build/vbash-VERSION-x86_64.AppImage from build/vbash (run `make` first), with GStreamer, the plugins vbash
# uses and their libraries bundled by packaging/gst_bundle.py; the base system's libraries (libc, X11, ALSA,
# GPU drivers) stay out, as in other AppImages. Every bundled file finds its libraries through its rpath, so
# AppRun is vbash itself.
# Needs python3, pkg-config, GStreamer with the plugins installed, patchelf ($PATCHELF) and appimagetool
# ($APPIMAGETOOL). VERSION is $VBASH_VERSION, else the app's Cargo.toml version.
set -euo pipefail
cd "$(dirname "$0")/../.."

version=${VBASH_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)}
appdir=build/AppDir
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" "$appdir/usr/share/icons/hicolor/512x512/apps" \
    "$appdir/usr/share/vbash"
cp build/vbash "$appdir/usr/bin/vbash"
python3 packaging/gst_bundle.py linux "$appdir/usr/bin/vbash" --patchelf "${PATCHELF:-patchelf}"
cp -r examples LICENSE "$appdir/usr/share/vbash/"
cp packaging/linux/vbash.desktop "$appdir/usr/share/applications/"
cp packaging/vbash.png "$appdir/usr/share/icons/hicolor/512x512/apps/"
# appimagetool reads the desktop entry, the icon and AppRun from the AppDir's top.
cp packaging/linux/vbash.desktop packaging/vbash.png "$appdir/"
ln -s vbash.png "$appdir/.DirIcon"
ln -s usr/bin/vbash "$appdir/AppRun"
out=build/vbash-$version-x86_64.AppImage
rm -f "$out"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "${APPIMAGETOOL:-appimagetool}" --no-appstream "$appdir" "$out"
echo "AppImage: $out"
