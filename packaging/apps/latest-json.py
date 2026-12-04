#!/usr/bin/env python3
"""Assembles `latest.json`, the file the desktop app reads to update itself.

    packaging/apps/latest-json.py --dir dist --tag v1.2.0 \
        --require linux-x86_64,darwin-aarch64,darwin-x86_64,windows-x86_64 \
        [--repo mlafraise/memex] [--notes-file notes.md] [--output dist/latest.json]

`--dir` holds the installers under the names given by collect.sh, each
update bundle next to its `.sig` (the signature made by the Tauri bundler
with the updater key). The result lists, per platform, the download
address of the bundle on the GitHub release of `--tag` and its signature.

The app only trusts the signature: it is checked against the public key
compiled into the installed app before anything is run. This file can
therefore not make an app install something the key holder did not sign,
but a wrong address or a missing platform would leave users without
updates. So the script refuses to write a partial file: every platform in
`--require` must be present, with a signature.
"""

import argparse
import datetime
import json
import os
import re
import sys

# Suffix of an update bundle (after `Memex_<version>_`) -> updater platform.
# The keys are those the updater plugin looks up: `<os>-<arch>`, with
# `darwin` for macOS.
BUNDLES = {
    "linux_x86_64.AppImage": "linux-x86_64",
    "linux_aarch64.AppImage": "linux-aarch64",
    "macos_x86_64.app.tar.gz": "darwin-x86_64",
    "macos_aarch64.app.tar.gz": "darwin-aarch64",
    "windows_x86_64-setup.exe": "windows-x86_64",
    "windows_aarch64-setup.exe": "windows-aarch64",
}

TAG = re.compile(r"^v(\d+\.\d+\.\d+(?:-[0-9A-Za-z]+(?:\.[0-9A-Za-z]+)*)?)$")
REPO = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")


class Refused(Exception):
    """The manifest cannot be assembled from what was given."""


def assemble(directory, tag, repo, notes="", required=(), now=None):
    """Returns the manifest as a dictionary."""
    match = TAG.match(tag)
    if not match:
        raise Refused(f"'{tag}' is not a release tag (expected vX.Y.Z or vX.Y.Z-suffix)")
    if not REPO.match(repo):
        raise Refused(f"'{repo}' is not a repository name (expected owner/name)")
    version = match.group(1)
    prefix = f"Memex_{version}_"

    platforms = {}
    for name in sorted(os.listdir(directory)):
        if not name.startswith(prefix):
            continue
        platform = BUNDLES.get(name[len(prefix):])
        if platform is None:
            continue
        signature_path = os.path.join(directory, name + ".sig")
        if not os.path.isfile(signature_path):
            # An unsigned bundle is of no use to the updater; whether its
            # platform was expected is decided below.
            continue
        with open(signature_path, encoding="utf-8") as file:
            signature = file.read().strip()
        if not signature:
            raise Refused(f"{name}.sig is empty")
        platforms[platform] = {
            "signature": signature,
            "url": f"https://github.com/{repo}/releases/download/{tag}/{name}",
        }

    unknown = [p for p in required if p not in BUNDLES.values()]
    if unknown:
        raise Refused(f"unknown platform(s): {', '.join(unknown)}")
    missing = [p for p in required if p not in platforms]
    if missing:
        raise Refused(f"no signed update bundle for: {', '.join(missing)}")
    if not platforms:
        raise Refused(f"no signed update bundle for version {version} in {directory}")

    now = now or datetime.datetime.now(datetime.timezone.utc)
    return {
        "version": version,
        "notes": notes.strip(),
        "pub_date": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": platforms,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description="Assemble the updater manifest of the desktop app.")
    parser.add_argument("--dir", required=True, help="directory holding the installers and their .sig files")
    parser.add_argument("--tag", required=True, help="release tag, e.g. v1.2.0")
    parser.add_argument("--repo", default="mlafraise/memex", help="GitHub repository, owner/name")
    parser.add_argument("--notes-file", help="file holding the release notes shown in the update prompt")
    parser.add_argument("--require", default="", help="comma-separated platforms that must be present")
    parser.add_argument("--output", help="where to write the manifest (default: <dir>/latest.json)")
    args = parser.parse_args(argv)

    notes = ""
    if args.notes_file:
        with open(args.notes_file, encoding="utf-8") as file:
            notes = file.read()
    required = [p for p in args.require.split(",") if p]
    try:
        manifest = assemble(args.dir, args.tag, args.repo, notes, required)
    except (Refused, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    output = args.output or os.path.join(args.dir, "latest.json")
    with open(output, "w", encoding="utf-8") as file:
        json.dump(manifest, file, indent=2, ensure_ascii=False)
        file.write("\n")
    print(f"{output}: version {manifest['version']}, platforms: {', '.join(sorted(manifest['platforms']))}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
