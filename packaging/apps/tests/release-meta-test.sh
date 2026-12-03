#!/bin/sh
# Tests of release-meta.sh. Run: packaging/apps/tests/release-meta-test.sh

set -eu

script="$(cd "$(dirname "$0")/.." && pwd)/release-meta.sh"
failures=0

field() { # tag, key
    "$script" "$1" | sed -n "s/^$2=//p"
}

expect() { # tag, key, value
    got=$(field "$1" "$2")
    if [ "$got" != "$3" ]; then
        echo "FAIL $1: $2 is '$got', expected '$3'"
        failures=$((failures + 1))
    fi
}

refuse() { # tag
    if "$script" "$1" >/dev/null 2>&1; then
        echo "FAIL $1: accepted"
        failures=$((failures + 1))
    fi
}

expect v1.2.3 version 1.2.3
expect v1.2.3 marketing_version 1.2.3
expect v1.2.3 prerelease false
expect v1.2.3 title "Memex v1.2.3"
expect v1.2.3 build_number 1020399

expect v0.1.0-rc.1 version 0.1.0-rc.1
expect v0.1.0-rc.1 marketing_version 0.1.0
expect v0.1.0-rc.1 prerelease true
expect v0.1.0-rc.1 title "Memex v0.1.0-rc.1"
expect v0.1.0-rc.1 build_number 10001
expect v0.1.0-rc.12 build_number 10012
expect v0.1.0 build_number 10099
expect v0.1.1-beta build_number 10100
expect v0.1.1-beta2 build_number 10102
expect v0.1.1-7 build_number 10107
expect v0.1.1-rc.08 build_number 10108
expect v2.0.0-alpha.1 build_number 2000001
expect v10.20.30 build_number 10203099

# Each step of a release line is a larger number than the one before.
previous=0
for tag in v0.1.0-rc.1 v0.1.0-rc.2 v0.1.0 v0.1.1-rc.1 v0.1.1 v0.2.0-beta.1 v0.2.0 v1.0.0-rc.1 v1.0.0; do
    n=$(field "$tag" build_number)
    if [ "$n" -le "$previous" ]; then
        echo "FAIL $tag: build number $n does not exceed $previous"
        failures=$((failures + 1))
    fi
    previous=$n
done

for tag in "" 1.2.3 v1.2 v1.2.3.4 v01.2.3 v1.2.3- v1.2.3-rc..1 "v1.2.3 " v1.2.3+build vx.y.z main v1.100.0 v1.0.100 v1.0.0-rc.99 v0.0.0-rc.0 'v1.2.3;id' 'v1.2.3-x y'; do
    refuse "$tag"
done

# The repository's own version passes the check under its own tag only.
root="$(cd "$(dirname "$0")/../../.." && pwd)"
current=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")
if ! "$script" "v$current" --check >/dev/null; then
    echo "FAIL --check refuses the current version v$current"
    failures=$((failures + 1))
fi
if "$script" v999.0.0 --check >/dev/null 2>&1; then
    echo "FAIL --check accepts a tag that is not the current version"
    failures=$((failures + 1))
fi

if [ "$failures" -ne 0 ]; then
    echo "$failures failure(s)"
    exit 1
fi
echo "release-meta: ok"
