#!/bin/sh
# Checks that a tag may release the commit checked out: the tag is `v` followed by the
# workspace version, and the commit is on `main` (origin/main, fetched first).
set -eu

tag=${1:?usage: packaging/release-check.sh <tag>}
cd "$(dirname "$0")/.."
version=$(cargo pkgid -p klenba-client | sed 's/.*[#@]//')
if [ "$tag" != "v$version" ]; then
    echo "release-check: the tag is $tag, but the workspace version is $version (tag v$version)" >&2
    exit 1
fi
git fetch --quiet origin main
if ! git merge-base --is-ancestor HEAD origin/main; then
    echo "release-check: $(git rev-parse --short HEAD) is not on main" >&2
    exit 1
fi
echo "release-check: $tag releases $(git rev-parse --short HEAD)"
