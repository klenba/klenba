#!/bin/sh
# Writes THIRD-PARTY-NOTICES for the klenba client to the file named by $1: every
# third-party crate built into it, grouped by license, with each license's text.
# Downloads cargo-about, pinned and checked, unless it is already on the PATH at the
# pinned version.
set -eu

out=${1:?usage: packaging/notices.sh <output file>}
version=0.9.2
case "$(uname -m)" in
    x86_64) arch=x86_64 sha256=9099a59e820c38a68b9d65f300662a567d56562f9a10f6aa4c7e86c17c2566af ;;
    aarch64 | arm64) arch=aarch64 sha256=af5169282fb6f84e13471493f405437e43ac517744c9ae12fbe2cdf0a6f0e5a8 ;;
    *) echo "notices.sh: no cargo-about for $(uname -m)" >&2; exit 1 ;;
esac
root=$(cd "$(dirname "$0")/.." && pwd)

if cargo about --version 2>/dev/null | grep -qx "cargo-about $version"; then
    about="cargo about"
else
    tools=${KLENBA_TOOLS:-$root/target/tools}
    name=cargo-about-$version-$arch-unknown-linux-musl
    if [ ! -x "$tools/$name/cargo-about" ]; then
        mkdir -p "$tools"
        curl -sSfL --retry 5 --retry-delay 10 -o "$tools/$name.tar.gz" \
            "https://github.com/EmbarkStudios/cargo-about/releases/download/$version/$name.tar.gz"
        echo "$sha256  $tools/$name.tar.gz" | sha256sum -c - >/dev/null
        tar -xzf "$tools/$name.tar.gz" -C "$tools"
    fi
    about="$tools/$name/cargo-about"
fi

cd "$root"
$about generate --config packaging/about.toml \
    --manifest-path crates/klenba-client/Cargo.toml \
    --output-file "$out" packaging/about.hbs
