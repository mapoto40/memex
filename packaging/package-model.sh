#!/bin/sh
# Packages the embedding model used by semantic search as a release asset.
#
#   packaging/package-model.sh <output-dir> [<manifest.json>]
#
# The manifest (default: the one compiled into the binary,
# crates/memex-embed/models/potion-multilingual-128M.json) names the upstream
# repository, the exact revision and the SHA-256 of every file. Files marked
# "upstream" are downloaded at that revision; the others are taken from
# crates/memex-embed/models/<id>.<name>. Every file is checked against the
# manifest before anything is packaged: a changed upstream file fails the
# build instead of reaching a release.
#
# Produces, in <output-dir>:
#   memex-model-<id>.tar.gz          memex-model-<id>/{manifest.json, files…}
#   memex-model-<id>.tar.gz.sha256   checked by `memex model install`
#
# MODEL_CACHE=<dir> reuses files already downloaded there (they are checked
# like fresh downloads). Needs curl, python3, tar and sha256sum.

set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "usage: $0 <output-dir> [<manifest.json>]" >&2
    exit 2
fi

root=$(cd "$(dirname "$0")/.." && pwd)
out="$1"
manifest="${2:-$root/crates/memex-embed/models/potion-multilingual-128M.json}"
[ -f "$manifest" ] || { echo "no such manifest: $manifest" >&2; exit 1; }

field() {
    python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$manifest" "$1"
}
id=$(field id)
source_url=$(field source)
revision=$(field revision)
case "$id" in
    *[!A-Za-z0-9._-]* | .* | "") echo "invalid model id: $id" >&2; exit 1 ;;
esac

name="memex-model-$id"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$name" "$out"

# One line per file: <name> <sha256> <size> <upstream: 1 or 0>
python3 -c '
import json, sys
for f in json.load(open(sys.argv[1]))["files"]:
    print(f["name"], f["sha256"], f["size"], 1 if f.get("upstream") else 0)
' "$manifest" >"$work/files"

while read -r file sum size upstream; do
    case "$file" in
        */* | .* | "") echo "invalid file name in the manifest: $file" >&2; exit 1 ;;
    esac
    dest="$work/$name/$file"
    if [ "$upstream" = 1 ]; then
        if [ -n "${MODEL_CACHE:-}" ] && [ -f "$MODEL_CACHE/$file" ]; then
            cp "$MODEL_CACHE/$file" "$dest"
        else
            echo "downloading $file" >&2
            curl -fsSL --retry 3 -o "$dest" "$source_url/resolve/$revision/$file"
        fi
    else
        cp "$(dirname "$manifest")/$id.$file" "$dest"
    fi
    actual_size=$(wc -c <"$dest" | tr -d ' ')
    actual_sum=$(sha256sum "$dest" | cut -d ' ' -f 1)
    if [ "$actual_size" != "$size" ] || [ "$actual_sum" != "$sum" ]; then
        echo "$file does not match the manifest:" >&2
        echo "  expected $sum ($size bytes)" >&2
        echo "  got      $actual_sum ($actual_size bytes)" >&2
        exit 1
    fi
done <"$work/files"

cp "$manifest" "$work/$name/manifest.json"

# Reproducible where the tools allow it: fixed owner and dates, sorted names.
tar -C "$work" --owner=0 --group=0 --numeric-owner --sort=name --mtime='2020-01-01 00:00:00Z' \
    -cf - "$name" 2>/dev/null | gzip -n >"$out/$name.tar.gz" ||
    tar -C "$work" -czf "$out/$name.tar.gz" "$name"

(
    cd "$out"
    sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
)

echo "$out/$name.tar.gz"
