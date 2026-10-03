#!/bin/sh
# Makes a release's downloads. $1 is the version; $2 a directory holding klenba-x86_64,
# klenba-aarch64, klenba-macos and THIRD-PARTY-NOTICES. Writes to $3: releases/<version>/
# with a tarball per platform, SHA256SUMS and its signature SHA256SUMS.asc, and beside it
# klenba.asc (the release key's public half) and rpm/klenba.repo (Fedora's repository
# file). The key is KLENBA_SIGNING_KEY_FILE.
set -eu

version=${1:?usage: packaging/release-files.sh <version> <binaries> <output>}
bin=$(cd "${2:?}" && pwd)
out=${3:?}
root=$(cd "$(dirname "$0")/.." && pwd)
. "$root/packaging/signing.sh"

dir=$out/releases/$version
mkdir -p "$dir" "$out/rpm"
stage=$(mktemp -d)
for platform in linux-x86_64:klenba-x86_64 linux-aarch64:klenba-aarch64 macos-universal:klenba-macos; do
    name=klenba-$version-${platform%%:*}
    mkdir "$stage/$name"
    cp "$bin/${platform#*:}" "$stage/$name/klenba"
    chmod 755 "$stage/$name/klenba"
    cp "$root/LICENSE" "$bin/THIRD-PARTY-NOTICES" "$stage/$name/"
    tar -czf "$dir/$name.tar.gz" -C "$stage" "$name"
done
rm -rf "$stage"
(cd "$dir" && sha256sum ./*.tar.gz | sed 's| \./| |' >SHA256SUMS)
gpg --batch --yes --local-user "$KEY_ID" --armor --detach-sign --output "$dir/SHA256SUMS.asc" "$dir/SHA256SUMS"
gpg --batch --armor --export "$KEY_ID" >"$out/klenba.asc"
cp "$root/packaging/klenba.repo" "$out/rpm/klenba.repo"
ls -1 "$dir"
