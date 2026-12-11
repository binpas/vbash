#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds build/vbash.app and build/vbash-VERSION-macos-ARCH.dmg on macOS from build/cargo/release/vbash, with the
# GStreamer plugins vbash uses and their libraries copied from GStreamer.framework by packaging/gst_bundle.py
# (Contents/Frameworks), the examples and LICENSE in Contents/Resources, and the icon. Every file is signed ad hoc:
# the app is not notarized, so Gatekeeper asks once (right-click, Open).
# GSTREAMER_FRAMEWORK is the framework's version folder; VERSION is $VBASH_VERSION, else the app's Cargo.toml version.
set -euo pipefail
cd "$(dirname "$0")/../.."

version=${VBASH_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)}
gst=${GSTREAMER_FRAMEWORK:-/Library/Frameworks/GStreamer.framework/Versions/1.0}
app=build/vbash.app
rm -rf "$app" build/vbash.iconset
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" build/vbash.iconset
cp build/cargo/release/vbash "$app/Contents/MacOS/vbash"
sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" packaging/vbash.png --out "build/vbash.iconset/icon_${size}x${size}.png" >/dev/null
    if [ "$size" -le 256 ]; then
        sips -z $((size * 2)) $((size * 2)) packaging/vbash.png --out "build/vbash.iconset/icon_${size}x${size}@2x.png" >/dev/null
    fi
done
iconutil -c icns build/vbash.iconset -o "$app/Contents/Resources/vbash.icns"
cp -r examples LICENSE "$app/Contents/Resources/"
python3 packaging/gst_bundle.py macos "$app/Contents/MacOS/vbash" --gst "$gst"
# Signs vbash and seals the app, after the bundler signed every library, plugin and the scanner.
codesign --force --sign - "$app"
codesign --verify --strict --verbose=2 "$app"

dmg=build/vbash-$version-macos-$(uname -m).dmg
stage=build/dmg
rm -rf "$stage" "$dmg"
mkdir -p "$stage"
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -volname vbash -srcfolder "$stage" -ov -format UDZO "$dmg"
echo "App: $app; disk image: $dmg"
