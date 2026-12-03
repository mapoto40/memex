#!/usr/bin/env python3
"""Decides how a desktop release build is signed, from the secrets present.

    python packaging/apps/build-config.py --os <linux|macos|windows> --output <file.json>

Run by .github/workflows/desktop-release.yml before `cargo tauri build`.
The step gives it every signing secret as an environment variable (empty
when the secret does not exist). It writes:

  - <file.json>: configuration merged over tauri.conf.json (`--config`);
  - $GITHUB_ENV: the variables the Tauri bundler reads, but only those
    that have a value. The bundler treats a variable that is set but empty
    as a certificate to import, and fails; passing the secrets straight to
    the build step would therefore break builds without secrets;
  - $GITHUB_OUTPUT: `signed` and `updater` (true/false);
  - $GITHUB_STEP_SUMMARY and `::warning::` lines: what is missing.

A build without secrets is still produced, unsigned, so that the pipeline
can be tried before any certificate is bought. A set of secrets that is
only half there is an error: it is a mistake, not a choice.
"""

import argparse
import json
import os
import secrets
import sys

PUBKEY_PLACEHOLDER = "REPLACE_WITH_THE_UPDATER_PUBLIC_KEY"

AZURE = [
    "AZURE_TENANT_ID",
    "AZURE_CLIENT_ID",
    "AZURE_CLIENT_SECRET",
    "AZURE_TRUSTED_SIGNING_ENDPOINT",
    "AZURE_TRUSTED_SIGNING_ACCOUNT",
    "AZURE_TRUSTED_SIGNING_PROFILE",
]
# Read by trusted-signing-cli itself when the bundler runs it.
AZURE_CREDENTIALS = AZURE[:3]


class Misconfigured(Exception):
    """The secrets contradict each other."""


class Plan:
    def __init__(self):
        self.config = {}
        self.export = {}
        self.warnings = []
        self.notes = []
        self.signed = False
        self.updater = False

    def set(self, path, value):
        node = self.config
        for key in path[:-1]:
            node = node.setdefault(key, {})
        node[path[-1]] = value


def given(env, name):
    return (env.get(name) or "").strip()


def all_or_none(env, names, what):
    """True if every variable is set, False if none is; a mix is an error."""
    present = [n for n in names if given(env, n)]
    if present and len(present) != len(names):
        missing = ", ".join(n for n in names if n not in present)
        raise Misconfigured(f"{what}: {', '.join(present)} set but {missing} missing")
    return bool(present)


def plan(system, env, pubkey):
    """What to build with, for `system`, given the secrets in `env`."""
    result = Plan()

    # Updater signatures, on every system.
    if given(env, "TAURI_SIGNING_PRIVATE_KEY"):
        if not pubkey or pubkey == PUBKEY_PLACEHOLDER:
            raise Misconfigured(
                "TAURI_SIGNING_PRIVATE_KEY is set but plugins.updater.pubkey in tauri.conf.json is still the "
                "placeholder: installed apps could not verify the updates (see docs/desktop-release.md)"
            )
        result.set(["bundle", "createUpdaterArtifacts"], True)
        result.export["TAURI_SIGNING_PRIVATE_KEY"] = given(env, "TAURI_SIGNING_PRIVATE_KEY")
        if given(env, "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"):
            result.export["TAURI_SIGNING_PRIVATE_KEY_PASSWORD"] = given(env, "TAURI_SIGNING_PRIVATE_KEY_PASSWORD")
        result.updater = True
        result.notes.append("Update bundles are signed with the updater key.")
    else:
        result.warnings.append(
            "TAURI_SIGNING_PRIVATE_KEY is not set: no update signatures, no latest.json. "
            "Apps installed from this release will not update themselves."
        )

    if system == "linux":
        result.signed = True
        result.notes.append("Linux packages are not code-signed (the AppImage update is covered by the updater key).")

    elif system == "macos":
        if all_or_none(env, ["APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD"], "macOS certificate"):
            # Base64 is often pasted with line breaks, which the bundler's
            # decoder refuses; they carry no data.
            result.export["APPLE_CERTIFICATE"] = "".join(given(env, "APPLE_CERTIFICATE").split())
            result.export["APPLE_CERTIFICATE_PASSWORD"] = given(env, "APPLE_CERTIFICATE_PASSWORD")
            result.notes.append("Signed with the Developer ID certificate.")
            api = all_or_none(
                env, ["APPLE_API_KEY", "APPLE_API_ISSUER", "APPLE_API_KEY_PATH"], "App Store Connect API key"
            )
            apple_id = all_or_none(env, ["APPLE_ID", "APPLE_PASSWORD", "APPLE_TEAM_ID"], "Apple ID notarization")
            if api:
                for name in ["APPLE_API_KEY", "APPLE_API_ISSUER", "APPLE_API_KEY_PATH"]:
                    result.export[name] = given(env, name)
                result.signed = True
                result.notes.append("Notarized with the App Store Connect API key, and stapled.")
            elif apple_id:
                for name in ["APPLE_ID", "APPLE_PASSWORD", "APPLE_TEAM_ID"]:
                    result.export[name] = given(env, name)
                result.signed = True
                result.notes.append("Notarized with the Apple ID, and stapled.")
            else:
                result.warnings.append(
                    "No notarization credentials: the app is signed but NOT notarized. "
                    "Gatekeeper will refuse to open it on other Macs."
                )
        else:
            # Apple Silicon refuses to run code with no signature at all;
            # an ad-hoc one ("-") needs no certificate.
            result.set(["bundle", "macOS", "signingIdentity"], "-")
            result.warnings.append(
                "APPLE_CERTIFICATE is not set: UNSIGNED macOS build (ad-hoc signature, not notarized). "
                "Gatekeeper will refuse to open it unless the user overrides it."
            )

    elif system == "windows":
        azure = all_or_none(env, AZURE, "Azure Trusted Signing")
        thumbprint = given(env, "WINDOWS_CERTIFICATE_THUMBPRINT")
        if azure:
            result.set(
                ["bundle", "windows", "signCommand"],
                {
                    "cmd": "trusted-signing-cli",
                    "args": [
                        "-e",
                        given(env, "AZURE_TRUSTED_SIGNING_ENDPOINT"),
                        "-a",
                        given(env, "AZURE_TRUSTED_SIGNING_ACCOUNT"),
                        "-c",
                        given(env, "AZURE_TRUSTED_SIGNING_PROFILE"),
                        "-d",
                        "Memex",
                        "%1",
                    ],
                },
            )
            for name in AZURE_CREDENTIALS:
                result.export[name] = given(env, name)
            result.signed = True
            result.notes.append("Signed with Azure Trusted Signing.")
            if thumbprint:
                result.notes.append("A certificate file is also configured; Azure Trusted Signing takes precedence.")
        elif thumbprint:
            result.set(["bundle", "windows", "certificateThumbprint"], thumbprint)
            result.signed = True
            result.notes.append("Signed with the code-signing certificate.")
        else:
            result.warnings.append(
                "No Windows signing secrets: UNSIGNED installer. "
                "SmartScreen will warn users before running it."
            )

    else:
        raise Misconfigured(f"unknown system '{system}'")

    return result


def append(path_variable, text):
    path = os.environ.get(path_variable)
    if path:
        with open(path, "a", encoding="utf-8") as file:
            file.write(text)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Decide how a desktop release build is signed.")
    parser.add_argument("--os", required=True, choices=["linux", "macos", "windows"])
    parser.add_argument("--output", required=True, help="where to write the configuration override")
    parser.add_argument(
        "--tauri-conf",
        default=os.path.join(os.path.dirname(__file__), "..", "..", "apps", "desktop", "src-tauri", "tauri.conf.json"),
    )
    args = parser.parse_args(argv)

    with open(args.tauri_conf, encoding="utf-8") as file:
        pubkey = json.load(file).get("plugins", {}).get("updater", {}).get("pubkey", "")
    try:
        result = plan(args.os, os.environ, pubkey)
    except Misconfigured as error:
        print(f"::error::{error}")
        return 1

    with open(args.output, "w", encoding="utf-8") as file:
        json.dump(result.config, file, indent=2)
        file.write("\n")

    for name, value in result.export.items():
        # Multi-line form, with a delimiter the value cannot contain.
        delimiter = f"EOF_{secrets.token_hex(16)}"
        append("GITHUB_ENV", f"{name}<<{delimiter}\n{value}\n{delimiter}\n")
    append("GITHUB_OUTPUT", f"signed={str(result.signed).lower()}\nupdater={str(result.updater).lower()}\n")

    summary = [f"### Signing ({args.os})", ""]
    summary += [f"- {note}" for note in result.notes]
    summary += [f"- :warning: **{warning}**" for warning in result.warnings]
    append("GITHUB_STEP_SUMMARY", "\n".join(summary) + "\n\n")
    for warning in result.warnings:
        print(f"::warning::{warning}")
    for note in result.notes:
        print(note)
    return 0


if __name__ == "__main__":
    sys.exit(main())
