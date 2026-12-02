#!/bin/sh
# Builds nothing: expects target/debug/memex (cargo build -p memex-cli).
# Starts a throwaway server, runs the interop script against it, stops it.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="${MEMEX_BIN:-$here/../../target/debug/memex}"
port="${PORT:-8793}"
work=$(mktemp -d)
trap 'kill "$pid" 2>/dev/null || true; rm -rf "$work"' EXIT

printf 'data_dir = "%s/data"\nlisten = "127.0.0.1:%s"\n' "$work" "$port" > "$work/config.toml"
NO_COLOR=1 "$bin" serve --config "$work/config.toml" > "$work/log" 2>&1 &
pid=$!
for _ in $(seq 1 50); do
  grep -q 'setup?key=' "$work/log" 2>/dev/null && break
  sleep 0.2
done
key=$(sed -n 's/.*setup?key=\([A-Za-z0-9_-]*\).*/\1/p' "$work/log" | head -n 1)
[ -n "$key" ] || { echo "server did not start:"; cat "$work/log"; exit 1; }

cd "$here"
[ -d node_modules ] || npm install --no-audit --no-fund --silent
node interop.mjs "http://127.0.0.1:$port" "$key"
