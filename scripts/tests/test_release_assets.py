import tempfile
from pathlib import Path
import unittest

from scripts.release_assets import stage


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for filename in ["nsis/app.exe", "msi/app.msi", "dmg/app.dmg", "dmg/app-portable.zip"]:
            path = self.root / filename
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(b"fixture")
        self.win = self.root / "translation-tool-windows-x64"
        self.mac = self.root / "translation-tool-macos-aarch64"

    def test_each_platform_must_have_both_formats(self):
        (self.root / "msi/app.msi").unlink()
        (self.root / "nsis/app2.exe").write_bytes(b"fixture")
        with self.assertRaisesRegex(ValueError, "Missing"):
            stage("windows-x64", self.root, self.win)
        (self.root / "dmg/app-portable.zip").write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "empty"):
            stage("macos-aarch64", self.root, self.mac)

    def test_verify_download_before_publish(self):
        stage("windows-x64", self.root, self.win)
        stage("macos-aarch64", self.root, self.mac)
        stage("publish", self.root, self.root / "out", "v1.2.3")
        sums = (self.root / "out/SHA256SUMS-v1.2.3.txt").read_text().splitlines()
        self.assertEqual(len(sums), 4)
        (self.mac / "app.dmg").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "Checksum mismatch"):
            stage("publish", self.root, self.root / "bad", "v1.2.3")
