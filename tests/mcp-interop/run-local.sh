#!/bin/sh
# The same interop script against the desktop app in Local mode: the MCP
# client connects to the device's endpoint for AI assistants and the
# request is approved through the app, not in a browser.
# Builds nothing: expects target/debug/examples/desktop-headless
# (cargo build -p memex-desktop --example desktop-headless).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="${MEMEX_DESKTOP_BIN:-$here/../../target/debug/examples/desktop-headless}"
work=$(mktemp -d)
trap 'kill "$pid" 2>/dev/null || true; rm -rf "$work"' EXIT

NO_COLOR=1 "$bin" "$work/app" "$work/brains" > "$work/log" 2>&1 &
pid=$!
entry=""
for _ in $(seq 1 50); do
  entry=$(grep -o 'http://127[^ ]*' "$work/log" 2>/dev/null | head -n 1 || true)
  [ -n "$entry" ] && break
  sleep 0.2
done
[ -n "$entry" ] || { echo "the desktop core did not start:"; cat "$work/log"; exit 1; }

cd "$here"
[ -d node_modules ] || npm install --no-audit --no-fund --silent
node interop.mjs --local "$entry"
