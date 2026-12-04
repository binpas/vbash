#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Prints update.json for a release: its version, its release page and, per platform, the download URL, size and
SHA-256 of the file vbash installs from (crates/app/src/update.rs reads it). CI signs it with minisign; the public half
of the key is packaging/update.pub.

    packaging/update_manifest.py VERSION DIST_DIR DOWNLOAD_URL NOTES_URL > DIST_DIR/update.json

DOWNLOAD_URL is the folder the files are downloaded from, such as
https://github.com/binpas/vbash/releases/download/v0.3.0.
"""
import hashlib
import json
import os
import sys

FILES = {
    "windows-x64": "vbash-{version}-windows-x64-setup.exe",
    "linux-x86_64": "vbash-{version}-x86_64.AppImage",
    "macos-arm64": "vbash-{version}-macos-arm64.dmg",
}


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def main():
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    version, dist, url, notes = sys.argv[1:]
    files = {}
    for platform, pattern in FILES.items():
        name = pattern.format(version=version)
        path = os.path.join(dist, name)
        if not os.path.exists(path):
            print(f"update_manifest.py: no {name}; {platform} gets no update", file=sys.stderr)
            continue
        files[platform] = {"url": f"{url.rstrip('/')}/{name}", "size": os.path.getsize(path), "sha256": sha256(path)}
    if not files:
        sys.exit(f"update_manifest.py: no release files in {dist}")
    json.dump({"version": version, "notes": notes, "files": files}, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
