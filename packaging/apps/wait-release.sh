#!/bin/sh
# Waits until the GitHub release of a tag is published.
#
#   packaging/apps/wait-release.sh <tag> [<minutes>]
#
# Needs the `gh` CLI, authenticated (GH_TOKEN) and pointed at the
# repository (GH_REPO or a checkout).
#
# The release is created by the server's workflow (release.yml), once its
# binaries are built and signed. The app workflows start from the same
# tag, in parallel, and attach their files to that release. They never
# create it themselves: `gh release create` in release.yml fails when the
# release already exists, so creating it here would break the server
# release whenever the apps finish first. Waiting has no such race.
#
# While release.yml uploads its files the release is a draft; adding
# files then would work, but the workflow is not done and may still
# fail, so the wait continues until the release is public.

set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "usage: $0 <tag> [<minutes>]" >&2
    exit 2
fi

tag="$1"
minutes="${2:-90}"
deadline=$(($(date +%s) + minutes * 60))

while :; do
    state=$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null || echo missing)
    case "$state" in
        false)
            echo "Release $tag is published."
            exit 0
            ;;
        true) echo "Release $tag is still a draft; waiting." ;;
        *) echo "Release $tag does not exist yet; waiting." ;;
    esac
    if [ "$(date +%s)" -ge "$deadline" ]; then
        echo "::error::No published release for $tag after $minutes minutes. It is created by the Release workflow (release.yml): check that it succeeded, then re-run this job."
        exit 1
    fi
    sleep 30
done
