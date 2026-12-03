#!/bin/sh
# Gathers the installers built by `cargo tauri build` under the names
# they carry on the GitHub release.
#
#   packaging/apps/collect.sh <bundle-dir> <version> <os> <arch> <output-dir>
#
#   <bundle-dir>  target/<triple>/release/bundle
#   <os>          linux | macos | windows
#   <arch>        x86_64 | aarch64
#
# Tauri names some bundles without the version or the architecture
# (`Memex.app.tar.gz` for both Macs), so they would overwrite each other
# on the release. The names produced here are a contract:
# packaging/apps/latest-json.py maps them to the updater's platforms, and
# the documentation links to them.
#
#   Memex_<version>_linux_<arch>.AppImage      (+ .sig)   also the Linux update
#   Memex_<version>_linux_<arch>.deb
#   Memex_<version>_linux_<arch>.rpm
#   Memex_<version>_macos_<arch>.dmg
#   Memex_<version>_macos_<arch>.app.tar.gz    (+ .sig)   the macOS update
#   Memex_<version>_windows_<arch>-setup.exe   (+ .sig)   also the Windows update
#
# A `.sig` file exists only when the build was given the updater key; it
# is copied when present.

set -eu

if [ "$#" -ne 5 ]; then
    echo "usage: $0 <bundle-dir> <version> <os> <arch> <output-dir>" >&2
    exit 2
fi

bundles="$1"
version="${2#v}"
os="$3"
arch="$4"
out="$5"

case "$arch" in
    x86_64 | aarch64) ;;
    *) echo "error: unknown architecture '$arch'" >&2; exit 2 ;;
esac

[ -d "$bundles" ] || { echo "error: no such directory: $bundles" >&2; exit 1; }
mkdir -p "$out"
base="Memex_${version}_${os}_${arch}"

# Copies the single file matching <subdir>/*<suffix> to <base><new-suffix>.
take() { # subdir, suffix, new suffix, required|optional
    found=""
    count=0
    for file in "$bundles/$1"/*"$2"; do
        [ -f "$file" ] || continue
        found="$file"
        count=$((count + 1))
    done
    if [ "$count" -eq 0 ]; then
        if [ "$4" = required ]; then
            echo "error: no *$2 in $bundles/$1" >&2
            exit 1
        fi
        return 0
    fi
    if [ "$count" -gt 1 ]; then
        # A stale bundle of another version would be published under
        # this version's name.
        echo "error: several *$2 in $bundles/$1; build from a clean directory" >&2
        exit 1
    fi
    cp "$found" "$out/$base$3"
    echo "$base$3"
}

case "$os" in
    linux)
        take appimage .AppImage .AppImage required
        take appimage .AppImage.sig .AppImage.sig optional
        take deb .deb .deb required
        take rpm .rpm .rpm required
        ;;
    macos)
        take dmg .dmg .dmg required
        take macos .app.tar.gz .app.tar.gz optional
        take macos .app.tar.gz.sig .app.tar.gz.sig optional
        ;;
    windows)
        take nsis -setup.exe -setup.exe required
        take nsis -setup.exe.sig -setup.exe.sig optional
        ;;
    *)
        echo "error: unknown system '$os'" >&2
        exit 2
        ;;
esac
