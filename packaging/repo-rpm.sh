#!/bin/sh
# Adds .rpm packages (already signed) to the dnf repository in the directory $1 (made if
# missing), keeping what it holds: one repository per architecture, <arch>/, each
# indexed again and its repomd.xml signed. Runs on Fedora, with createrepo_c and gpg.
# The key is KLENBA_SIGNING_KEY_FILE.
set -eu

repo=${1:?usage: packaging/repo-rpm.sh <repository> <package.rpm>...}
shift
. "$(dirname "$0")/signing.sh"

for package in "$@"; do
    case $package in
        *.x86_64.rpm) arch=x86_64 ;;
        *.aarch64.rpm) arch=aarch64 ;;
        *) echo "repo-rpm: no architecture in $package" >&2; exit 1 ;;
    esac
    mkdir -p "$repo/$arch"
    cp "$package" "$repo/$arch/"
done
for arch in x86_64 aarch64; do
    [ -d "$repo/$arch" ] || continue
    createrepo_c --quiet --update "$repo/$arch"
    gpg --batch --yes --local-user "$KEY_ID" --armor --detach-sign \
        --output "$repo/$arch/repodata/repomd.xml.asc" "$repo/$arch/repodata/repomd.xml"
done
echo "repo-rpm: $(ls "$repo"/*/*.rpm | wc -l) packages"
