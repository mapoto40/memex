#!/bin/sh
# Derives everything the app workflows need to know from a release tag.
#
#   packaging/apps/release-meta.sh <tag> [--check]
#
# Prints `key=value` lines (the format of $GITHUB_OUTPUT):
#
#   tag=v1.2.0-rc.1
#   version=1.2.0-rc.1            version of the app, as in Cargo.toml
#   marketing_version=1.2.0       what the stores display
#   build_number=1020001          Android versionCode and iOS build number
#   title=Memex v1.2.0-rc.1       title of the GitHub release
#   prerelease=true               a tag with a suffix is a pre-release
#
# The title and the pre-release rule are those of the server's release
# workflow (.github/workflows/release.yml): both workflows publish to the
# same GitHub release and must describe it the same way.
#
# The build number must grow with every upload to a store, including from
# one release candidate to the next, which the stores' own version fields
# cannot express: major*1000000 + minor*10000 + patch*100 + stage, where
# stage is the number ending the pre-release suffix (rc.3 -> 3) and 99 for
# the final release.
#
# With --check, also fails unless the root Cargo.toml and the app's
# Cargo.toml both carry that version.

set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || { [ "$#" -eq 2 ] && [ "$2" != "--check" ]; }; then
    echo "usage: $0 <tag> [--check]" >&2
    exit 2
fi

tag="$1"
if ! printf '%s\n' "$tag" | grep -Eq '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z]+(\.[0-9A-Za-z]+)*)?$'; then
    echo "error: '$tag' is not a release tag (expected vX.Y.Z or vX.Y.Z-suffix)" >&2
    exit 1
fi

version="${tag#v}"
marketing="${version%%-*}"
major="${marketing%%.*}"
rest="${marketing#*.}"
minor="${rest%%.*}"
patch="${rest#*.}"

case "$version" in
    *-*)
        prerelease=true
        # The digits ending the suffix, without leading zeros (which the
        # shell would read as octal).
        stage=$(printf '%s\n' "${version#*-}" | sed 's/^.*[^0-9]//; s/^0*//')
        stage="${stage:-0}"
        ;;
    *)
        prerelease=false
        stage=99
        ;;
esac

if [ "$minor" -gt 99 ] || [ "$patch" -gt 99 ] || [ "$major" -gt 2000 ]; then
    echo "error: $version does not fit the build number scheme (minor and patch must be below 100)" >&2
    exit 1
fi
if [ "$prerelease" = true ] && [ "$stage" -gt 98 ]; then
    echo "error: the pre-release number of $version must be below 99" >&2
    exit 1
fi
build_number=$((major * 1000000 + minor * 10000 + patch * 100 + stage))
if [ "$build_number" -lt 1 ]; then
    echo "error: $version gives build number 0, which the stores refuse" >&2
    exit 1
fi

if [ "${2:-}" = "--check" ]; then
    root=$(cd "$(dirname "$0")/../.." && pwd)
    workspace=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")
    app=$(sed -n '/^\[package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/apps/desktop/src-tauri/Cargo.toml")
    if [ "$workspace" != "$version" ]; then
        echo "error: tag $tag does not match the version in Cargo.toml ($workspace)" >&2
        exit 1
    fi
    if [ "$app" != "$version" ]; then
        echo "error: tag $tag does not match the version in apps/desktop/src-tauri/Cargo.toml ($app)" >&2
        exit 1
    fi
fi

cat <<META
tag=$tag
version=$version
marketing_version=$marketing
build_number=$build_number
title=Memex $tag
prerelease=$prerelease
META
