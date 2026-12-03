"""Tests of build-config.py. Run: python3 -m unittest discover -s packaging/apps/tests"""

import importlib.util
import json
import os
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("build_config", os.path.join(HERE, "..", "build-config.py"))
build_config = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build_config)

KEY = "dW50cnVzdGVkIGNvbW1lbnQ6IHJlYWwga2V5"
CERT = {"APPLE_CERTIFICATE": "MIIK", "APPLE_CERTIFICATE_PASSWORD": "pw"}
API = {"APPLE_API_KEY": "ABC123", "APPLE_API_ISSUER": "uuid", "APPLE_API_KEY_PATH": "/tmp/AuthKey_ABC123.p8"}
APPLE_ID = {"APPLE_ID": "a@example.org", "APPLE_PASSWORD": "abcd-efgh", "APPLE_TEAM_ID": "TEAM123456"}
AZURE = {name: f"value-of-{name}" for name in build_config.AZURE}


class Plans(unittest.TestCase):
    def test_no_secret_at_all(self):
        for system in ["linux", "macos", "windows"]:
            # Absent secrets reach the script as empty variables.
            env = {name: "" for name in ["TAURI_SIGNING_PRIVATE_KEY", "APPLE_CERTIFICATE", *build_config.AZURE]}
            plan = build_config.plan(system, env, build_config.PUBKEY_PLACEHOLDER)
            self.assertEqual(plan.export, {}, system)
            self.assertFalse(plan.updater)
            self.assertNotIn("createUpdaterArtifacts", plan.config.get("bundle", {}))
            self.assertTrue(any("TAURI_SIGNING_PRIVATE_KEY" in w for w in plan.warnings))
        self.assertTrue(build_config.plan("linux", {}, "").signed)
        mac = build_config.plan("macos", {}, "")
        self.assertFalse(mac.signed)
        self.assertEqual(mac.config["bundle"]["macOS"]["signingIdentity"], "-")
        self.assertTrue(any("UNSIGNED" in w for w in mac.warnings))
        windows = build_config.plan("windows", {}, "")
        self.assertFalse(windows.signed)
        self.assertEqual(windows.config, {})
        self.assertTrue(any("UNSIGNED" in w for w in windows.warnings))

    def test_updater_key(self):
        env = {"TAURI_SIGNING_PRIVATE_KEY": "secret", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD": "pw"}
        plan = build_config.plan("linux", env, KEY)
        self.assertTrue(plan.updater)
        self.assertIs(plan.config["bundle"]["createUpdaterArtifacts"], True)
        self.assertEqual(plan.export, env)
        self.assertEqual(plan.warnings, [])
        # A key without a password exports no empty password.
        plan = build_config.plan("linux", {"TAURI_SIGNING_PRIVATE_KEY": "secret"}, KEY)
        self.assertEqual(list(plan.export), ["TAURI_SIGNING_PRIVATE_KEY"])

    def test_updater_key_without_public_key_is_refused(self):
        for pubkey in [build_config.PUBKEY_PLACEHOLDER, ""]:
            with self.assertRaisesRegex(build_config.Misconfigured, "placeholder"):
                build_config.plan("linux", {"TAURI_SIGNING_PRIVATE_KEY": "secret"}, pubkey)

    def test_macos_signed_and_notarized(self):
        plan = build_config.plan("macos", {**CERT, **API}, "")
        self.assertTrue(plan.signed)
        self.assertEqual(plan.export, {**CERT, **API})
        self.assertNotIn("macOS", plan.config.get("bundle", {}))
        plan = build_config.plan("macos", {**CERT, **APPLE_ID}, "")
        self.assertTrue(plan.signed)
        self.assertEqual(plan.export, {**CERT, **APPLE_ID})
        # The API key wins when both are given.
        plan = build_config.plan("macos", {**CERT, **API, **APPLE_ID}, "")
        self.assertNotIn("APPLE_ID", plan.export)

    def test_line_breaks_in_the_certificate_are_removed(self):
        plan = build_config.plan("macos", {**CERT, "APPLE_CERTIFICATE": "MIIK\nAAAA\r\nBBBB\n"}, "")
        self.assertEqual(plan.export["APPLE_CERTIFICATE"], "MIIKAAAABBBB")

    def test_macos_signed_but_not_notarized(self):
        plan = build_config.plan("macos", CERT, "")
        self.assertFalse(plan.signed)
        self.assertEqual(plan.export, CERT)
        self.assertTrue(any("NOT notarized" in w for w in plan.warnings))

    def test_half_configured_is_an_error(self):
        cases = [
            ("macos", {"APPLE_CERTIFICATE": "MIIK"}),
            ("macos", {**CERT, "APPLE_API_KEY": "ABC123"}),
            ("macos", {**CERT, "APPLE_ID": "a@example.org", "APPLE_PASSWORD": "x"}),
            ("windows", {k: v for k, v in AZURE.items() if k != "AZURE_CLIENT_SECRET"}),
        ]
        for system, env in cases:
            with self.assertRaises(build_config.Misconfigured, msg=str(env)):
                build_config.plan(system, env, "")

    def test_windows_azure(self):
        plan = build_config.plan("windows", AZURE, "")
        self.assertTrue(plan.signed)
        command = plan.config["bundle"]["windows"]["signCommand"]
        self.assertEqual(command["cmd"], "trusted-signing-cli")
        self.assertEqual(command["args"][-1], "%1")
        self.assertIn("value-of-AZURE_TRUSTED_SIGNING_PROFILE", command["args"])
        # Credentials travel in the environment, never on the command line.
        self.assertEqual(sorted(plan.export), sorted(build_config.AZURE_CREDENTIALS))
        self.assertNotIn("value-of-AZURE_CLIENT_SECRET", json.dumps(plan.config))

    def test_windows_certificate(self):
        plan = build_config.plan("windows", {"WINDOWS_CERTIFICATE_THUMBPRINT": "AB12"}, "")
        self.assertTrue(plan.signed)
        self.assertEqual(plan.config["bundle"]["windows"], {"certificateThumbprint": "AB12"})
        both = build_config.plan("windows", {**AZURE, "WINDOWS_CERTIFICATE_THUMBPRINT": "AB12"}, "")
        self.assertIn("signCommand", both.config["bundle"]["windows"])
        self.assertNotIn("certificateThumbprint", both.config["bundle"]["windows"])


class Command(unittest.TestCase):
    def test_files_written(self):
        with tempfile.TemporaryDirectory() as tmp:
            paths = {name: os.path.join(tmp, name) for name in ["GITHUB_ENV", "GITHUB_OUTPUT", "GITHUB_STEP_SUMMARY"]}
            conf = os.path.join(tmp, "tauri.conf.json")
            with open(conf, "w", encoding="utf-8") as file:
                json.dump({"plugins": {"updater": {"pubkey": KEY}}}, file)
            output = os.path.join(tmp, "override.json")
            env = {**paths, **CERT, "TAURI_SIGNING_PRIVATE_KEY": "line1\nline2", "APPLE_ID": ""}
            with mock.patch.dict(os.environ, env, clear=True):
                code = build_config.main(["--os", "macos", "--output", output, "--tauri-conf", conf])
            self.assertEqual(code, 0)
            with open(output, encoding="utf-8") as file:
                self.assertEqual(json.load(file), {"bundle": {"createUpdaterArtifacts": True}})
            with open(paths["GITHUB_ENV"], encoding="utf-8") as file:
                exported = file.read()
            self.assertRegex(exported, r"TAURI_SIGNING_PRIVATE_KEY<<(EOF_\w+)\nline1\nline2\n\1\n")
            self.assertIn("APPLE_CERTIFICATE<<", exported)
            self.assertNotIn("APPLE_ID", exported)
            with open(paths["GITHUB_OUTPUT"], encoding="utf-8") as file:
                self.assertEqual(file.read(), "signed=false\nupdater=true\n")
            with open(paths["GITHUB_STEP_SUMMARY"], encoding="utf-8") as file:
                self.assertIn("NOT notarized", file.read())

    def test_the_repository_configuration_is_readable(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.dict(os.environ, {}, clear=True):
                code = build_config.main(["--os", "linux", "--output", os.path.join(tmp, "o.json")])
            self.assertEqual(code, 0)


if __name__ == "__main__":
    unittest.main()
