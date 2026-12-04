#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Prints update.json for a release: its version, its release page and, per platform, the download URL, size and
SHA-256 of the file vbash installs from (crates/app/src/update.rs reads it). CI signs it with minisign; the public half
of the key is packaging/update.pub.

    packaging/update_manifest.py [--require-all] VERSION DIST_DIR DOWNLOAD_URL NOTES_URL > DIST_DIR/update.json

DOWNLOAD_URL is the folder the files are downloaded from, such as
https://github.com/binpas/vbash/releases/download/v0.3.0.
"""
import argparse
import hashlib
import json
import os
import stat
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
    parser = argparse.ArgumentParser(description="Print update.json for the installed updater.")
    parser.add_argument("--require-all", action="store_true", help="require a nonempty installer for every platform")
    parser.add_argument("version")
    parser.add_argument("dist", metavar="DIST_DIR")
    parser.add_argument("url", metavar="DOWNLOAD_URL")
    parser.add_argument("notes", metavar="NOTES_URL")
    args = parser.parse_args()
    installers = {}
    for platform, pattern in FILES.items():
        name = pattern.format(version=args.version)
        path = os.path.join(args.dist, name)
        try:
            info = os.stat(path)
        except FileNotFoundError:
            if args.require_all:
                parser.error(f"missing required installer: {name}")
            print(f"update_manifest.py: no {name}; {platform} gets no update", file=sys.stderr)
            continue
        if args.require_all and (not stat.S_ISREG(info.st_mode) or info.st_size == 0):
            parser.error(f"required installer is not a nonempty file: {name}")
        installers[platform] = (name, path, info.st_size)
    if not installers:
        sys.exit(f"update_manifest.py: no release files in {args.dist}")
    base = args.url.rstrip("/")
    files = {platform: {"url": f"{base}/{name}", "size": size, "sha256": sha256(path)}
             for platform, (name, path, size) in installers.items()}
    json.dump({"version": args.version, "notes": args.notes, "files": files}, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
