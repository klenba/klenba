#!/bin/sh
# Packages a release of the klenba client for Linux. $1 is the version; $2 a directory
# holding klenba-x86_64, klenba-aarch64 and THIRD-PARTY-NOTICES (LICENSE comes from the
# repository). Writes to $2/packages/: a .deb, an .rpm and a .pkg.tar.zst for each
# architecture. With KLENBA_SIGNING_KEY_FILE naming an armored private key, the rpm
# packages are signed inside, and the pacman packages get detached .sig files. nfpm is
# downloaded, pinned and checked.
set -eu

version=${1:?usage: packaging/package.sh <version> <directory>}
dir=$(cd "${2:?usage: packaging/package.sh <version> <directory>}" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)
tools=${KLENBA_TOOLS:-$root/target/tools}
nfpm_version=2.47.0
nfpm_sha256=0660ca602b2d2d2ae4781a06c692b3eeb9d437ffea05b831d76e41f4a3188783

nfpm=$tools/nfpm-$nfpm_version/nfpm
if [ ! -x "$nfpm" ]; then
    mkdir -p "$tools/nfpm-$nfpm_version"
    curl -sSfL --retry 5 --retry-delay 10 -o "$tools/nfpm-$nfpm_version.tar.gz" \
        "https://github.com/goreleaser/nfpm/releases/download/v$nfpm_version/nfpm_${nfpm_version}_Linux_x86_64.tar.gz"
    echo "$nfpm_sha256  $tools/nfpm-$nfpm_version.tar.gz" | sha256sum -c - >/dev/null
    tar -xzf "$tools/nfpm-$nfpm_version.tar.gz" -C "$tools/nfpm-$nfpm_version" nfpm
fi

key=${KLENBA_SIGNING_KEY_FILE:-}
if [ -n "$key" ]; then
    key=$(cd "$(dirname "$key")" && pwd)/$(basename "$key")
    GNUPGHOME=$(mktemp -d)
    export GNUPGHOME
    trap 'rm -rf "$GNUPGHOME" "$dir/stage"' EXIT
    gpg --batch --quiet --import "$key"
else
    trap 'rm -rf "$dir/stage"' EXIT
fi

mkdir -p "$dir/packages"
for arch in x86_64 aarch64; do
    case $arch in x86_64) goarch=amd64 ;; aarch64) goarch=arm64 ;; esac
    rm -rf "$dir/stage"
    mkdir -p "$dir/stage"
    cp "$dir/klenba-$arch" "$dir/stage/klenba"
    cp "$root/LICENSE" "$dir/THIRD-PARTY-NOTICES" "$dir/stage/"
    for packager in deb rpm archlinux; do
        if [ "$packager" = rpm ] && [ -z "$key" ]; then
            config=$(mktemp)
            sed '/^rpm:/,$d' "$root/packaging/nfpm.yaml" >"$config"
        else
            config=$root/packaging/nfpm.yaml
        fi
        (cd "$dir/stage" && KLENBA_VERSION=$version KLENBA_ARCH=$goarch \
            KLENBA_SIGNING_KEY_FILE=$key \
            "$nfpm" package --config "$config" --packager "$packager" --target "$dir/packages/")
    done
done

if [ -n "$key" ]; then
    for package in "$dir"/packages/*.pkg.tar.zst; do
        gpg --batch --yes --detach-sign --no-armor --output "$package.sig" "$package"
    done
fi
ls -1 "$dir/packages"
