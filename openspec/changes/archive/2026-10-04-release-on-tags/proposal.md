# Proposal

Status: ready-for-agent

## Why

Releasing klenba is all manual today. The owner deploys the Worker by hand from their checkout. The client has no build anyone can install: each computer builds it from source. Nothing is reachable away from home either, because `git.abeautifulplace.dev` resolves to a home address (`192.168.1.116`). A Homebrew tap, release downloads or Forgejo's package registries served from the forge would fail anywhere else.

## What Changes

- **A version tag is a release.** The owner bumps the workspace version and pushes a tag `vX.Y.Z` on a commit in `main`. CI then runs the full suite on that commit, the same jobs as any push. If it passes, CI:
  1. deploys the Worker to `api.klenba.app` and checks that `/v1/health` reports the tag's commit;
  2. builds the client:
     - for macOS, as one universal binary (Apple silicon and Intel), on the Mac runner;
     - for Linux, as static binaries for x86_64 and aarch64, which run on any distribution;
  3. publishes the files on Cloudflare, at `dl.klenba.app` (an R2 bucket):
     - tarballs and checksums;
     - signed apt (Debian, Ubuntu), dnf (Fedora) and pacman (Arch, Omarchy) repositories;
  4. updates a Homebrew tap on GitHub, `klenba/homebrew-klenba`. Its formula downloads from `dl.klenba.app`.

  A tag that doesn't match the workspace version, or that isn't on `main`, ships nothing. A Worker that doesn't come up reporting the tag's commit stops the release before any client is published.
- **The client builds on every push to `main` too.** A broken macOS or Linux build shows up before release day. It is only published from a tag.
- **Install with a package manager.** `brew install klenba/klenba/klenba` on macOS. After adding klenba's repository once, `apt install klenba`, `dnf install klenba` or `pacman -S klenba`. Updates come the same way.
- **A license.** klenba is proprietary: the binaries are free to download and use, and the source is not licensed. Every package and tarball includes the notices of the third-party code built into it, which the dependencies' licenses (all permissive) require.
- **Deploys change hands.** The owner's tag is the deploy. Agents never push tags, and never deploy. `CLAUDE.md` says so in place of "deploys are run by the owner". `npx wrangler deploy` by hand stays for emergencies only.
- **Docs:**
  - `docs/client.md`: installing klenba on each system;
  - `docs/server.md`: releasing, and what each release does;
  - `docs/release-setup.md`: the owner's one-time setup.
- **Not here:**
  - Windows;
  - signing and notarizing the macOS build with an Apple Developer ID. Homebrew doesn't mark its downloads as quarantined, so an ad-hoc signature runs;
  - the AUR, Flatpak and Snap;
  - publishing the source;
  - releasing the home server, which is due to be retired.

## Capabilities

### New Capabilities

- `releases`: what a version tag does (checks, the Worker deploy, the client builds), where releases are published, and how each system installs and updates klenba.

### Modified Capabilities

None.

## Impact

- `.forgejo/workflows/ci.yml`:
  - build jobs for macOS and Linux;
  - jobs that only a version tag runs: the release check, the Worker deploy, publishing, package-manager smoke tests, and the tap update.
- New `packaging/`:
  - nfpm's package configuration;
  - scripts that build the apt, dnf and pacman repositories in a directory;
  - the Homebrew formula's template;
  - the notices configuration.
- `Cargo.toml` and a new `LICENSE`: the proprietary license. `deny.toml` keeps checking that every dependency's license is permissive.
- `CLAUDE.md`, `docs/client.md`, `docs/server.md`, and the new `docs/release-setup.md`.
- New pinned tools, each downloaded with a checked SHA-256 like cargo-deny: zig and cargo-zigbuild (cross-builds), nfpm (packages), cargo-about (notices) and rclone (uploads to R2).
- The owner's one-time setup:
  - an R2 bucket with the custom domain `dl.klenba.app`, and an R2 key that can write to it;
  - a Cloudflare API token that can deploy the Worker;
  - a GPG signing key;
  - the GitHub repository `klenba/homebrew-klenba`, and a token limited to it;
  - all of them as Forgejo secrets.
- The home runners must be up for a release. Without one, a release waits until it is.

## Comments

- 2026-10-03: the owner released `v0.1.0` by creating a release in the forge's UI, which tags `v0.1.0` on `b8fafce` and starts the same run as pushing the tag. Run 753 passed all 15 jobs:
  - `api.klenba.app` reports `b8fafce`. This deploy also shipped `observe-the-worker`.
  - `dl.klenba.app` serves the downloads and the apt, dnf and pacman repositories. `SHA256SUMS` verifies against the release key `5CB2 9F0B B188 43D8 B76C 41B0 4CA2 0C67 FC79 F12B`.
  - The smoke test installed `klenba 0.1.0 (b8fafce)` on Debian, Ubuntu, Fedora and Arch.
  - The tap's formula points at the macOS tarball, with its checksum.
- The owner then installed klenba with the package managers:
  - On Omarchy, with pacman. The background sync now runs `/usr/bin/klenba`. The old copy in `~/.local/bin` wasn't a cargo install, so `docs/client.md` now says how to remove a copied klenba too.
  - On the Mac, with `brew install klenba/klenba/klenba`.

  `klenba start` switched each one's background sync over, and `klenba status` shows `b8fafce` for both this klenba and the server.
