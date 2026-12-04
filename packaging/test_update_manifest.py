# SPDX-License-Identifier: GPL-3.0-only
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("update_manifest.py")
VERSION = "1.2.3"
DOWNLOAD = "https://example.invalid/download/v1.2.3"
NOTES = "https://example.invalid/tag/v1.2.3"
NAMES = {
    "windows-x64": "vbash-1.2.3-windows-x64-setup.exe",
    "linux-x86_64": "vbash-1.2.3-x86_64.AppImage",
    "macos-arm64": "vbash-1.2.3-macos-arm64.dmg",
}


class UpdateManifestTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.dist = Path(scratch.name)

    def generate(self, *flags):
        return subprocess.run([sys.executable, str(SCRIPT), *flags, VERSION, str(self.dist), DOWNLOAD + "/", NOTES],
                              capture_output=True, text=True, timeout=5)

    def installer(self, platform):
        name = NAMES[platform]
        data = platform.encode()
        (self.dist / name).write_bytes(data)
        return {"url": f"{DOWNLOAD}/{name}", "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}

    def test_complete_release_keeps_the_updater_contract(self):
        expected = {platform: self.installer(platform) for platform in NAMES}
        result = self.generate("--require-all")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"version": VERSION, "notes": NOTES, "files": expected})

    def test_strict_release_rejects_missing_empty_or_non_file_installer(self):
        for platform in NAMES:
            self.installer(platform)
        for platform, name in NAMES.items():
            path = self.dist / name
            path.unlink()
            for kind in ("missing", "empty", "directory"):
                with self.subTest(platform=platform, kind=kind):
                    if kind == "empty":
                        path.touch()
                    elif kind == "directory":
                        path.unlink()
                        path.mkdir()
                    result = self.generate("--require-all")
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(result.stdout, "")
                    self.assertIn(name, result.stderr)
            path.rmdir()
            self.installer(platform)

    def test_default_mode_still_emits_a_partial_manifest(self):
        expected = {"linux-x86_64": self.installer("linux-x86_64")}
        result = self.generate()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"version": VERSION, "notes": NOTES, "files": expected})
        self.assertIn(NAMES["windows-x64"], result.stderr)
        self.assertIn(NAMES["macos-arm64"], result.stderr)
