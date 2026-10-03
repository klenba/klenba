#!/bin/sh
# Adds .deb packages to the apt repository in the directory $1 (made if missing), keeping
# what it holds, and indexes and signs it again: dists/stable, component main, for amd64
# and arm64. Runs on Debian or Ubuntu, with apt-utils and gpg. The key is
# KLENBA_SIGNING_KEY_FILE.
set -eu

repo=${1:?usage: packaging/repo-apt.sh <repository> <package.deb>...}
shift
. "$(dirname "$0")/signing.sh"

mkdir -p "$repo/pool/main/k/klenba"
cp "$@" "$repo/pool/main/k/klenba/"
cd "$repo"
for arch in amd64 arm64; do
    mkdir -p "dists/stable/main/binary-$arch"
    apt-ftparchive --arch "$arch" packages pool >"dists/stable/main/binary-$arch/Packages"
    gzip -9 --keep --force "dists/stable/main/binary-$arch/Packages"
done
release=$(mktemp)
apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=klenba \
    -o APT::FTPArchive::Release::Label=klenba \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Components=main \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
    release dists/stable >"$release"
mv "$release" dists/stable/Release
chmod 644 dists/stable/Release
gpg --batch --yes --local-user "$KEY_ID" --clearsign --output dists/stable/InRelease dists/stable/Release
gpg --batch --yes --local-user "$KEY_ID" --armor --detach-sign --output dists/stable/Release.gpg dists/stable/Release
echo "repo-apt: $(ls pool/main/k/klenba | wc -l) packages"
