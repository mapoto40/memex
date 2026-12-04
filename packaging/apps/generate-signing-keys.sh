#!/usr/bin/env bash
# Generates the signing keys that can be created locally and writes them
# as GitHub secrets in an env file.
#
#   packaging/apps/generate-signing-keys.sh [output-directory]
#
# Default output directory: ~/memex-signing-keys. It must not exist yet:
# the script never overwrites a key.
#
# What it creates:
#   updater.key, updater.key.pub   the pair that signs app updates
#   memex-upload.jks               the Android upload keystore
#   secrets.env                    the secrets, ready for `gh secret set -f`
#   updater-public-key.txt         the value for plugins.updater.pubkey
#
# What it cannot create, because an account issues them: the Apple,
# Windows and Google Play credentials (docs/desktop-release.md and
# docs/mobile.md), and the minisign key of the server releases, which
# already exists (docs/release.md).
#
# Needs: openssl, keytool (any JDK) and the Tauri CLI
# (cargo install tauri-cli --version '^2' --locked).
#
# Keep the output directory offline, in two places. Losing the updater
# key means installed apps can never update again; never commit it.
set -euo pipefail

out="${1:-$HOME/memex-signing-keys}"

for tool in openssl keytool; do
  command -v "$tool" > /dev/null || { echo "missing: $tool" >&2; exit 1; }
done
cargo tauri --version > /dev/null 2>&1 || {
  echo "missing: the Tauri CLI (cargo install tauri-cli --version '^2' --locked)" >&2
  exit 1
}
if [ -e "$out" ]; then
  echo "$out already exists: refusing to overwrite keys" >&2
  exit 1
fi

umask 077
mkdir -p "$out"

# Letters and digits only: safe in an env file and on every command line.
password() {
  openssl rand -base64 48 | tr -dc 'A-Za-z0-9' | cut -c1-32
}

# ----- updater ---------------------------------------------------------------

updater_password="$(password)"
cargo tauri signer generate --ci -w "$out/updater.key" -p "$updater_password" > /dev/null
cp "$out/updater.key.pub" "$out/updater-public-key.txt"

# ----- Android ---------------------------------------------------------------

android_password="$(password)"
android_alias="upload"
# PKCS12 keystores use one password for the store and the key.
keytool -genkeypair -keystore "$out/memex-upload.jks" -storetype PKCS12 \
  -alias "$android_alias" -keyalg RSA -keysize 4096 -validity 10000 \
  -storepass "$android_password" -keypass "$android_password" \
  -dname "CN=Memex" > /dev/null 2>&1

# ----- secrets.env -----------------------------------------------------------

{
  echo "TAURI_SIGNING_PRIVATE_KEY=$(tr -d '\n' < "$out/updater.key")"
  echo "TAURI_SIGNING_PRIVATE_KEY_PASSWORD=$updater_password"
  echo "ANDROID_KEYSTORE=$(base64 < "$out/memex-upload.jks" | tr -d '\n')"
  echo "ANDROID_KEYSTORE_PASSWORD=$android_password"
  echo "ANDROID_KEY_ALIAS=$android_alias"
  echo "ANDROID_KEY_PASSWORD=$android_password"
} > "$out/secrets.env"

cat <<DONE
Keys written to $out

1. Send the secrets to GitHub:
     gh secret set -f "$out/secrets.env" --repo mlafraise/memex

2. Put this value in apps/desktop/src-tauri/tauri.conf.json as
   plugins.updater.pubkey, and commit:
     $(cat "$out/updater-public-key.txt")

3. Copy $out to two offline places, then delete secrets.env.
DONE
