#!/bin/sh
# Builds the klenba client for macOS as one universal executable, Apple silicon and
# Intel, into the directory named by $1 (klenba-macos), and checks it: both
# architectures, an ad-hoc signature, and the workspace version with a clean commit.
# Runs on a Mac with Xcode's command line tools.
set -eu

out=${1:?usage: packaging/build-macos.sh <output directory>}
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
version=$(cargo pkgid -p klenba-client | sed 's/.*[#@]//')
commit=$(git rev-parse --short HEAD)
target_dir=${CARGO_TARGET_DIR:-target}

slices=
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$target" >/dev/null
    cargo build --release --locked -p klenba-client --target "$target"
    slices="$slices $target_dir/$target/release/klenba"
done
mkdir -p "$out"
# shellcheck disable=SC2086 # two paths without spaces
lipo -create -output "$out/klenba-macos" $slices
# Signed again as a whole, ad hoc: Apple silicon runs nothing unsigned.
codesign --force --sign - "$out/klenba-macos"

archs=$(lipo -archs "$out/klenba-macos")
case "$archs" in
    *x86_64*arm64* | *arm64*x86_64*) echo "build-macos: architectures: $archs" ;;
    *) echo "build-macos: klenba-macos has only $archs" >&2; exit 1 ;;
esac
codesign --verify "$out/klenba-macos"
said=$("$out/klenba-macos" --version)
if [ "$said" != "klenba $version ($commit)" ]; then
    echo "build-macos: klenba says \"$said\", not \"klenba $version ($commit)\"" >&2
    exit 1
fi
echo "build-macos: $said"
