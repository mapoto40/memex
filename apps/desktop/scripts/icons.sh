#!/bin/sh
# Regenerates every icon of the app from the SVG sources in
# src-tauri/icons/src. Run it after changing one of them and commit the
# result: builds use the generated files, not the sources.
#
#   apps/desktop/scripts/icons.sh
#
# Needs the Tauri CLI (`cargo install tauri-cli --version '^2' --locked`).
# `app-icon.svg` is a copy of crates/memex-ui/static/icon.svg.

set -eu

tauri_dir=$(cd "$(dirname "$0")/../src-tauri" && pwd)
src="$tauri_dir/icons/src"
cd "$tauri_dir"

cp "$tauri_dir/../../../crates/memex-ui/static/icon.svg" "$src/app-icon.svg"

# Desktop bundles (png, icns, ico), Android (icons/android) and iOS
# (icons/ios). The mobile sets are copied into the generated projects by
# prepare-android.sh and prepare-ios.sh.
cargo tauri icon "$src/icons.json" --output "$tauri_dir/icons"

# Tray icons: 64 px, twice the largest size a tray draws.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$tauri_dir/icons/tray"
for name in idle syncing offline error template; do
    cargo tauri icon "$src/tray-$name.svg" --output "$work/$name" --png 64
    cp "$work/$name/64x64.png" "$tauri_dir/icons/tray/$name.png"
done
