#!/bin/sh
# Adds pacman packages, each with its .sig beside it, to the repository in the directory
# $1 (made if missing): one per architecture, <arch>/, whose database `klenba` lists the
# newest version and is signed. Older package files stay, for downgrading by hand. Runs
# on Arch, with pacman's repo-add and gpg. The key is KLENBA_SIGNING_KEY_FILE.
set -eu

repo=${1:?usage: packaging/repo-arch.sh <repository> <package.pkg.tar.zst>...}
shift
. "$(dirname "$0")/signing.sh"

for package in "$@"; do
    case $package in
        *-x86_64.pkg.tar.zst) arch=x86_64 ;;
        *-aarch64.pkg.tar.zst) arch=aarch64 ;;
        *) echo "repo-arch: no architecture in $package" >&2; exit 1 ;;
    esac
    mkdir -p "$repo/$arch"
    cp "$package" "$package.sig" "$repo/$arch/"
    # repo-add checks the package's signature, and signs the database.
    repo-add --quiet --verify --sign --key "$KEY_ID" "$repo/$arch/klenba.db.tar.gz" \
        "$repo/$arch/$(basename "$package")"
done
# repo-add makes klenba.db and klenba.files links to the archives; a bucket keeps no
# links, so they become copies.
for link in "$repo"/*/klenba.db "$repo"/*/klenba.db.sig "$repo"/*/klenba.files "$repo"/*/klenba.files.sig; do
    if [ -L "$link" ]; then
        cp --remove-destination "$(readlink -f "$link")" "$link"
    fi
done
echo "repo-arch: $(ls "$repo"/*/*.pkg.tar.zst | wc -l) packages"
