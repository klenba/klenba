#!/bin/sh
# Writes klenba's formula for version $1, whose macOS tarball has SHA-256 $2, to the
# file $3: packaging/homebrew/klenba.rb filled in.
set -eu

version=${1:?usage: packaging/homebrew.sh <version> <sha256> <formula>}
sha256=${2:?}
out=${3:?}
case $sha256 in
    *[!0-9a-f]* | "") echo "homebrew: $sha256 is not a SHA-256" >&2; exit 1 ;;
esac
[ ${#sha256} -eq 64 ] || { echo "homebrew: $sha256 is not a SHA-256" >&2; exit 1; }
sed -e "s/@VERSION@/$version/g" -e "s/@SHA256@/$sha256/g" \
    "$(dirname "$0")/homebrew/klenba.rb" >"$out"
