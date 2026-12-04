"""Tests of latest-json.py. Run: python3 -m unittest discover -s packaging/apps/tests"""

import datetime
import importlib.util
import json
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("latest_json", os.path.join(HERE, "..", "latest-json.py"))
latest_json = importlib.util.module_from_spec(spec)
spec.loader.exec_module(latest_json)

ALL = ["linux-x86_64", "darwin-aarch64", "darwin-x86_64", "windows-x86_64"]
WHEN = datetime.datetime(2026, 12, 3, 10, 30, 0, tzinfo=datetime.timezone.utc)


def write(directory, name, content="x"):
    with open(os.path.join(directory, name), "w", encoding="utf-8") as file:
        file.write(content)


def release(directory, version, signed=True):
    """A complete set of installers, as collect.sh names them."""
    for suffix in [
        "linux_x86_64.AppImage",
        "linux_x86_64.deb",
        "linux_x86_64.rpm",
        "macos_aarch64.dmg",
        "macos_aarch64.app.tar.gz",
        "macos_x86_64.dmg",
        "macos_x86_64.app.tar.gz",
        "windows_x86_64-setup.exe",
    ]:
        name = f"Memex_{version}_{suffix}"
        write(directory, name)
        if signed and suffix in latest_json.BUNDLES:
            write(directory, name + ".sig", f"signature of {suffix}\n")


class Assemble(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name

    def tearDown(self):
        self.tmp.cleanup()

    def test_a_complete_release(self):
        release(self.dir, "1.2.0")
        manifest = latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex", " Fixes.\n", ALL, WHEN)
        self.assertEqual(manifest["version"], "1.2.0")
        self.assertEqual(manifest["notes"], "Fixes.")
        self.assertEqual(manifest["pub_date"], "2026-12-03T10:30:00Z")
        self.assertEqual(sorted(manifest["platforms"]), sorted(ALL))
        self.assertEqual(
            manifest["platforms"]["darwin-aarch64"],
            {
                "signature": "signature of macos_aarch64.app.tar.gz",
                "url": "https://github.com/mlafraise/memex/releases/download/v1.2.0/Memex_1.2.0_macos_aarch64.app.tar.gz",
            },
        )
        self.assertTrue(manifest["platforms"]["linux-x86_64"]["url"].endswith("/Memex_1.2.0_linux_x86_64.AppImage"))
        self.assertTrue(manifest["platforms"]["windows-x86_64"]["url"].endswith("/Memex_1.2.0_windows_x86_64-setup.exe"))
        # Packages and disk images are for people, not for the updater.
        for entry in manifest["platforms"].values():
            self.assertFalse(entry["url"].endswith((".deb", ".rpm", ".dmg")))

    def test_a_pre_release(self):
        release(self.dir, "1.2.0-rc.1")
        manifest = latest_json.assemble(self.dir, "v1.2.0-rc.1", "mlafraise/memex", required=ALL)
        self.assertEqual(manifest["version"], "1.2.0-rc.1")
        self.assertIn("/download/v1.2.0-rc.1/Memex_1.2.0-rc.1_", manifest["platforms"]["linux-x86_64"]["url"])

    def test_a_missing_platform_is_refused(self):
        release(self.dir, "1.2.0")
        os.remove(os.path.join(self.dir, "Memex_1.2.0_windows_x86_64-setup.exe"))
        os.remove(os.path.join(self.dir, "Memex_1.2.0_windows_x86_64-setup.exe.sig"))
        with self.assertRaisesRegex(latest_json.Refused, "windows-x86_64"):
            latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex", required=ALL)
        # Without the requirement, the others are listed.
        manifest = latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex")
        self.assertNotIn("windows-x86_64", manifest["platforms"])

    def test_an_unsigned_bundle_does_not_count(self):
        release(self.dir, "1.2.0")
        os.remove(os.path.join(self.dir, "Memex_1.2.0_macos_x86_64.app.tar.gz.sig"))
        with self.assertRaisesRegex(latest_json.Refused, "darwin-x86_64"):
            latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex", required=ALL)

    def test_an_empty_signature_is_refused(self):
        release(self.dir, "1.2.0")
        write(self.dir, "Memex_1.2.0_linux_x86_64.AppImage.sig", "\n")
        with self.assertRaisesRegex(latest_json.Refused, "empty"):
            latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex")

    def test_unsigned_builds_give_no_manifest(self):
        release(self.dir, "1.2.0", signed=False)
        with self.assertRaisesRegex(latest_json.Refused, "no signed update bundle"):
            latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex")

    def test_other_versions_are_ignored(self):
        release(self.dir, "1.2.0")
        release(self.dir, "1.1.0")
        manifest = latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex", required=ALL)
        for entry in manifest["platforms"].values():
            self.assertIn("Memex_1.2.0_", entry["url"])
        # 1.2.0 is not a prefix match for 1.2.0-rc.1 and the reverse.
        with self.assertRaises(latest_json.Refused):
            latest_json.assemble(self.dir, "v1.2.0-rc.1", "mlafraise/memex")

    def test_bad_arguments(self):
        release(self.dir, "1.2.0")
        for tag in ["1.2.0", "v1.2", "latest", "v1.2.0/../x", ""]:
            with self.assertRaises(latest_json.Refused):
                latest_json.assemble(self.dir, tag, "mlafraise/memex")
        for repo in ["memex", "a/b/c", "a b/c", ""]:
            with self.assertRaises(latest_json.Refused):
                latest_json.assemble(self.dir, "v1.2.0", repo)
        with self.assertRaisesRegex(latest_json.Refused, "unknown platform"):
            latest_json.assemble(self.dir, "v1.2.0", "mlafraise/memex", required=["linux-amd64"])

    def test_the_command_writes_the_file(self):
        release(self.dir, "1.2.0")
        notes = os.path.join(self.dir, "notes.md")
        write(self.dir, "notes.md", "## Changes\n- “quoted” é\n")
        code = latest_json.main(["--dir", self.dir, "--tag", "v1.2.0", "--notes-file", notes, "--require", ",".join(ALL)])
        self.assertEqual(code, 0)
        with open(os.path.join(self.dir, "latest.json"), encoding="utf-8") as file:
            manifest = json.load(file)
        self.assertEqual(manifest["notes"], "## Changes\n- “quoted” é")
        self.assertRegex(manifest["pub_date"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        # A refusal writes nothing and fails.
        os.remove(os.path.join(self.dir, "latest.json"))
        code = latest_json.main(["--dir", self.dir, "--tag", "v9.9.9"])
        self.assertEqual(code, 1)
        self.assertFalse(os.path.exists(os.path.join(self.dir, "latest.json")))


if __name__ == "__main__":
    unittest.main()
