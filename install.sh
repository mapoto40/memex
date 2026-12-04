#!/bin/sh
# Memex installer.
#
#   curl -fsSL https://raw.githubusercontent.com/mlafraise/memex/main/install.sh | sh
#
# Downloads the memex binary for this machine from GitHub Releases, checks its
# SHA-256, installs it as /usr/local/bin/memex and starts the interactive
# assistant (`memex setup`), which does everything else.
#
# Environment:
#   MEMEX_VERSION       version to install (default: latest release), e.g. 0.3.1
#   MEMEX_BINARY        install this local binary instead of downloading
#   MEMEX_DOWNLOAD_URL  base URL holding the release files (default: GitHub)
#   MEMEX_PREFIX        install into $MEMEX_PREFIX/bin (default: /usr/local)
#   MEMEX_NO_RUN        set to 1 to install without starting the assistant
#
# Self-updates of an installed Memex are verified with a cryptographic
# signature by the binary itself; this script checks the published SHA-256.

set -eu

REPO="mlafraise/memex"
tmp=""

lang=en
case "${MEMEX_LANG:-${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}}" in
    fr*) lang=fr ;;
esac

# msg <id> [argument]: prints a message in the user's language.
msg() {
    id="$1"
    arg="${2:-}"
    if [ "$lang" = fr ]; then
        case "$id" in
            only_linux)  echo "Memex ne fonctionne que sous Linux (détecté : $arg)." ;;
            bad_arch)    echo "Processeur non pris en charge : $arg (x86_64 et aarch64 uniquement)." ;;
            need_tool)   echo "Outil nécessaire introuvable : $arg. Installe-le puis relance." ;;
            no_version)  echo "Impossible de trouver la dernière version. Indique MEMEX_VERSION=x.y.z." ;;
            downloading) echo "Téléchargement de Memex $arg..." ;;
            dl_failed)   echo "Échec du téléchargement de $arg" ;;
            bad_sum)     echo "La somme de contrôle SHA-256 ne correspond pas : fichier corrompu ou altéré. Abandon." ;;
            sum_ok)      echo "Somme de contrôle vérifiée." ;;
            no_binary)   echo "L'archive ne contient pas le programme memex." ;;
            not_found)   echo "Fichier introuvable : $arg" ;;
            need_root)   echo "Les droits d'administration sont nécessaires pour écrire dans $arg, et sudo est introuvable. Relance en root." ;;
            installed)   echo "Memex est installé : $arg" ;;
            starting)    echo "Lancement de l'assistant..." ;;
            run_later)   echo "Pour continuer, lance : $arg" ;;
        esac
    else
        case "$id" in
            only_linux)  echo "Memex only runs on Linux (detected: $arg)." ;;
            bad_arch)    echo "Unsupported processor: $arg (only x86_64 and aarch64)." ;;
            need_tool)   echo "Required tool not found: $arg. Install it and run this again." ;;
            no_version)  echo "Could not find the latest version. Set MEMEX_VERSION=x.y.z." ;;
            downloading) echo "Downloading Memex $arg..." ;;
            dl_failed)   echo "Download failed: $arg" ;;
            bad_sum)     echo "SHA-256 checksum mismatch: the file is corrupt or was tampered with. Aborting." ;;
            sum_ok)      echo "Checksum verified." ;;
            no_binary)   echo "The archive does not contain the memex program." ;;
            not_found)   echo "File not found: $arg" ;;
            need_root)   echo "Administrator rights are needed to write to $arg, and sudo was not found. Run this as root." ;;
            installed)   echo "Memex is installed: $arg" ;;
            starting)    echo "Starting the assistant..." ;;
            run_later)   echo "To continue, run: $arg" ;;
        esac
    fi
}

die() {
    msg "$@" >&2
    exit 1
}

cleanup() {
    if [ -n "$tmp" ]; then
        rm -rf "$tmp"
    fi
}

have() {
    command -v "$1" >/dev/null 2>&1
}

# fetch <url> <file>
fetch() {
    if have curl; then
        curl -fsSL --proto '=https,file' --retry 2 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        die need_tool "curl"
    fi
}

# latest_version: prints the version of the latest release (without the "v").
latest_version() {
    url="https://github.com/$REPO/releases/latest"
    if have curl; then
        final=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$url") || return 1
    elif have wget; then
        final=$(wget -q -S --spider "$url" 2>&1 | sed -n 's/^ *[Ll]ocation: *//p' | tail -n 1) || return 1
    else
        die need_tool "curl"
    fi
    version=$(printf '%s\n' "$final" | sed -n 's|.*/tag/v\{0,1\}\([0-9][0-9A-Za-z.+-]*\).*|\1|p')
    [ -n "$version" ] || return 1
    printf '%s\n' "$version"
}

sha256_of() {
    if have sha256sum; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif have shasum; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        die need_tool "sha256sum"
    fi
}

# as_root <command...>: runs directly when possible, else through sudo.
as_root() {
    if [ "$use_sudo" = 1 ]; then
        sudo "$@"
    else
        "$@"
    fi
}

main() {
    os=$(uname -s)
    [ "$os" = Linux ] || die only_linux "$os"
    machine=$(uname -m)
    case "$machine" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) die bad_arch "$machine" ;;
    esac

    tmp=$(mktemp -d)
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    if [ -n "${MEMEX_BINARY:-}" ]; then
        [ -f "$MEMEX_BINARY" ] || die not_found "$MEMEX_BINARY"
        source_binary="$MEMEX_BINARY"
    else
        have tar || die need_tool "tar"
        version="${MEMEX_VERSION:-}"
        version="${version#v}"
        if [ -z "$version" ]; then
            version=$(latest_version) || die no_version
        fi
        asset="memex-$version-$arch-unknown-linux-musl.tar.gz"
        base="${MEMEX_DOWNLOAD_URL:-https://github.com/$REPO/releases/download/v$version}"
        base="${base%/}"

        msg downloading "$version"
        fetch "$base/$asset" "$tmp/$asset" || die dl_failed "$base/$asset"
        fetch "$base/$asset.sha256" "$tmp/$asset.sha256" || die dl_failed "$base/$asset.sha256"

        expected=$(sed -n '1s/[[:space:]].*$//p' "$tmp/$asset.sha256" | tr 'A-F' 'a-f')
        actual=$(sha256_of "$tmp/$asset")
        if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
            die bad_sum
        fi
        msg sum_ok

        mkdir "$tmp/unpacked"
        tar -xzf "$tmp/$asset" -C "$tmp/unpacked"
        source_binary=$(find "$tmp/unpacked" -type f -name memex | head -n 1)
        [ -n "$source_binary" ] || die no_binary
    fi

    prefix="${MEMEX_PREFIX:-/usr/local}"
    dest="$prefix/bin/memex"
    # After `memex install`, the command is a symlink to the real binary in
    # the data directory (so that Memex can update itself): replace the
    # target, not the link.
    target="$dest"
    if [ -L "$dest" ]; then
        resolved=$(readlink -f "$dest" 2>/dev/null || true)
        if [ -n "$resolved" ]; then
            target="$resolved"
        fi
    fi
    target_dir=$(dirname "$target")

    use_sudo=0
    if [ "$(id -u)" != 0 ]; then
        if ! mkdir -p "$target_dir" 2>/dev/null || [ ! -w "$target_dir" ]; then
            have sudo || die need_root "$target_dir"
            use_sudo=1
        fi
    fi

    # Write next to the destination, then rename: the running server, if any,
    # keeps its old binary until it restarts.
    staged="$target.new.$$"
    as_root mkdir -p "$target_dir"
    as_root cp "$source_binary" "$staged"
    as_root chmod 0755 "$staged"
    if [ -e "$target" ]; then
        as_root chown --reference="$target" "$staged" 2>/dev/null || true
    fi
    as_root mv -f "$staged" "$target"
    msg installed "$dest"

    if [ "${MEMEX_NO_RUN:-0}" = 1 ]; then
        exit 0
    fi

    with_sudo=0
    if [ "$(id -u)" != 0 ] && have sudo; then
        with_sudo=1
    fi

    # stdin is the pipe from curl: give the assistant the terminal back.
    if (exec </dev/tty) 2>/dev/null; then
        msg starting
        cleanup
        trap - EXIT
        if [ "$with_sudo" = 1 ]; then
            exec sudo "$dest" setup </dev/tty
        fi
        exec "$dest" setup </dev/tty
    elif [ "$with_sudo" = 1 ]; then
        msg run_later "sudo $dest setup"
    else
        msg run_later "$dest setup"
    fi
}

# The whole script is read before anything runs: a download cut short cannot
# execute half of it.
main "$@"
