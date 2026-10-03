#!/bin/sh
# Builds the klenba client for Linux as static musl executables, for x86_64 and
# aarch64, into the directory named by $1 (klenba-x86_64, klenba-aarch64), and checks
# them: both static, and the x86_64 one saying the workspace version and a clean commit.
# zig (the C compiler for both) and cargo-zigbuild are downloaded, pinned and checked.
# Runs on an x86_64 Linux host, such as CI's rust container.
set -eu

out=${1:?usage: packaging/build-linux.sh <output directory>}
root=$(cd "$(dirname "$0")/.." && pwd)
tools=${KLENBA_TOOLS:-$root/target/tools}
zig_version=0.15.2
zig_sha256=02aa270f183da276e5b5920b1dac44a63f1a49e55050ebde3aecc9eb82f93239
zigbuild_version=0.23.4
zigbuild_sha256=9e3cf73485edbd45905c8aadbc0fdf869c7ddc3848f0c898229f2680db52e44b

# Downloads $1 to $tools/$2, checks it against $3, and unpacks it there.
fetch() {
    if [ ! -e "$tools/$2.done" ]; then
        mkdir -p "$tools"
        curl -sSfL --retry 5 --retry-delay 10 -o "$tools/$2" "$1"
        echo "$3  $tools/$2" | sha256sum -c - >/dev/null
        tar -xJf "$tools/$2" -C "$tools"
        touch "$tools/$2.done"
    fi
}
fetch "https://ziglang.org/download/$zig_version/zig-x86_64-linux-$zig_version.tar.xz" \
    "zig-$zig_version.tar.xz" "$zig_sha256"
fetch "https://github.com/rust-cross/cargo-zigbuild/releases/download/v$zigbuild_version/cargo-zigbuild-x86_64-unknown-linux-musl.tar.xz" \
    "cargo-zigbuild-$zigbuild_version.tar.xz" "$zigbuild_sha256"
PATH="$tools/zig-x86_64-linux-$zig_version:$tools/cargo-zigbuild-x86_64-unknown-linux-musl:$PATH"
export PATH

cd "$root"
version=$(cargo pkgid -p klenba-client | sed 's/.*[#@]//')
commit=$(git rev-parse --short HEAD)
mkdir -p "$out"
for arch in x86_64 aarch64; do
    target=$arch-unknown-linux-musl
    rustup target add "$target" >/dev/null
    cargo-zigbuild zigbuild --release --locked -p klenba-client --target "$target"
    cp "${CARGO_TARGET_DIR:-target}/$target/release/klenba" "$out/klenba-$arch"
    description=$(file -b "$out/klenba-$arch")
    case "$description" in
        *"statically linked"* | *"static-pie linked"*) ;;
        *) echo "build-linux: klenba-$arch is not static: $description" >&2; exit 1 ;;
    esac
    echo "build-linux: klenba-$arch: $description"
done

said=$("$out/klenba-x86_64" --version)
if [ "$said" != "klenba $version ($commit)" ]; then
    echo "build-linux: klenba says \"$said\", not \"klenba $version ($commit)\"" >&2
    exit 1
fi
echo "build-linux: $said"
