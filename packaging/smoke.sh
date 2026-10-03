#!/bin/sh
# Installs klenba in clean Debian, Ubuntu, Fedora and Arch containers, running the
# commands docs/client.md gives for each, and checks it says version $1. Runs those
# commands as they are, but as root (sudo does nothing) and answering yes to every
# question. KLENBA_DL replaces https://dl.klenba.app, and KLENBA_SMOKE_NETWORK names a
# Docker network to run on, for testing against a local copy. Needs docker.
set -eu

version=${1:?usage: packaging/smoke.sh <version>}
dl=${KLENBA_DL:-https://dl.klenba.app}
doc=$(dirname "$0")/../docs/client.md

# The first ```sh block under the heading $1 in docs/client.md.
block() {
    awk -v heading="$1" '
        $0 == heading { found = 1; next }
        found && $0 == "```sh" { inside = 1; next }
        inside && $0 == "```" { exit }
        inside { print }
    ' "$doc" | sed "s|https://dl.klenba.app|$dl|g"
}

failed=0
for image in debian:stable ubuntu:latest fedora:latest archlinux:latest; do
    case $image in
        debian:* | ubuntu:*)
            commands=$(block "### Debian and Ubuntu")
            prelude='apt-get update -qq && apt-get install -y -qq curl ca-certificates >/dev/null
echo "APT::Get::Assume-Yes \"true\";" >/etc/apt/apt.conf.d/90yes' ;;
        fedora:*)
            commands=$(block "### Fedora")
            prelude='echo assumeyes=True >>/etc/dnf/dnf.conf' ;;
        archlinux:*)
            commands=$(block "### Arch and Omarchy" | sed 's/pacman -Syu /pacman -Syu --noconfirm /')
            prelude='pacman-key --init >/dev/null 2>&1' ;;
    esac
    if [ -z "$commands" ]; then
        echo "smoke: no install commands for $image in docs/client.md" >&2
        exit 1
    fi
    script="set -e
sudo() { \"\$@\"; }
$prelude
$commands
klenba --version"
    said=$(docker run --rm ${KLENBA_SMOKE_NETWORK:+--network "$KLENBA_SMOKE_NETWORK"} \
        "$image" sh -c "$script" 2>&1 | tail -n 1)
    case $said in
        "klenba $version ("*) echo "smoke: $image: $said" ;;
        *) echo "smoke: $image: expected klenba $version, got: $said" >&2; failed=1 ;;
    esac
done
exit $failed
