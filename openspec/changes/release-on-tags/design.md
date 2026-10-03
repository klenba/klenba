# Design

## Context

- **CI** (`.forgejo/workflows/ci.yml`) runs on every push and pull request.
  - `check`, `worker` and `image` run on `ubuntu-latest` runners at home, in containers, with the Docker socket mounted.
  - `test-macos` runs on the owner's M1 Mac (`macos-arm64`): a host-mode runner, running as root, with its own rustup.
  - Downloaded tools are pinned and checked by SHA-256 (cargo-deny, Node.js).
- **The forge resolves to `192.168.1.116`.** Its runners reach Cloudflare and GitHub fine, but nothing outside the home network reaches the forge.
- **Builds record their commit** through `build/version.rs`: `-dirty` for a changed tree, `unknown` without git.
- **The Worker deploys** with `npx wrangler deploy` in `crates/klenba-worker`, using the wrangler that `package.json` pins. It serves `api.klenba.app` through `routes` in `wrangler.toml`. The `cloudtest` environment keeps `routes = []`.
- **The client's native code** is SQLite and aws-lc (TLS crypto), both built from bundled C. On Linux, the keychain goes through zbus, which is pure Rust; on macOS, through security-framework. Nothing links a system library on Linux, so a static musl build works.
- **macOS:** `klenba start` copies the binary into an app bundle and signs it ad hoc on the user's Mac, so any klenba binary works there.
- **Licenses:** every dependency's license is permissive (`deny.toml`). klenba's own crates have no license yet.

## Goals / Non-Goals

**Goals:**
- One action releases everything, from exactly the commit the suite passed on.
- Every file a user downloads is on Cloudflare, and signed or checksummed.
- Each piece of release logic can be run locally, without CI or credentials.

**Non-Goals:**
- Reproducible builds. A re-run rebuilds and may produce different bytes; the repositories are re-indexed to match.
- Release notes or a changelog.

## Decisions

### D1. Release jobs in `ci.yml`, run only for tags

The release jobs live in `ci.yml` and run only `if: startsWith(github.ref, 'refs/tags/v')`. Each `needs` the suite's jobs (`check`, `worker`, `image`, `test-macos`) and the release check (D2). A tag push runs the whole suite on the tagged commit, and the release follows only if it passed.

- *A separate `release.yml` that waits for the commit's CI status through the API*: no second run of the suite, but the release then depends on reading the status right. A run cancelled by a newer commit reports `failure` (seen 2026-09-30). One workflow with `needs` gets this right by construction.
- *Forgejo's reusable workflows (`workflow_call`)*: less mature in Forgejo than `needs` within one file.

### D2. The release check, first and cheap

The `release-check` job runs on a tag only, and fails unless:
- the tag is `v` followed by the workspace version (`cargo metadata`);
- the tagged commit is an ancestor of `origin/main`, after fetching `main`.

Every release job needs it. It also marks the checkout as safe (`git config --global --add safe.directory '*'`). Without that, git in a container refuses a checkout owned by another user, and every build would say `unknown`. Each build job does the same.

### D3. The Worker deploys before any client

The `deploy-worker` job runs `npx wrangler deploy` in `crates/klenba-worker`, with `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` from secrets. It uses the pinned Node.js, worker-build and the lockfile's wrangler, as the `worker` job does. It never passes `--env`. It then polls `https://api.klenba.app/v1/health` for up to two minutes until `version` equals `git rev-parse --short HEAD`, and fails if it never does.

Every publishing job needs `deploy-worker`. New clients therefore never go out ahead of the Worker they may need.

A bad deploy is rolled back with `npx wrangler rollback`, or fixed by tagging a fixed version. `docs/server.md` says which.

### D4. Linux: static musl builds with cargo-zigbuild

The `build-linux` job builds `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` with `cargo zigbuild --release -p klenba-client`. zig and cargo-zigbuild are pinned and checked by SHA-256, and zig is the C compiler for both targets.

The job checks that:
- `file` reports a static executable for each;
- the x86_64 binary's `--version` equals `klenba X.Y.Z (<commit>)` (D2's commit, with no `-dirty`).

It runs on every push to `main` and on tags, and uploads the binaries as job artifacts.

- *glibc builds*: tie the binary to a minimum glibc, which rules out older distributions.
- *`cross`*: runs Docker containers that mount the job's paths. With the Docker socket shared from inside a job container, those paths don't exist on the host.

### D5. macOS: one universal binary from the M1

The `build-macos` job runs on `macos-arm64`:
1. it adds the `x86_64-apple-darwin` target;
2. it builds both targets;
3. `lipo -create` makes one universal binary;
4. it checks `lipo -archs` lists both, and `--version` as in D4.

The linker signs each slice ad hoc. Like `build-linux`, it runs on `main` and on tags.

There's no Developer ID signing and no notarization (proposal, Not here). Homebrew doesn't quarantine what it downloads. A tarball downloaded with a browser is quarantined, and `docs/client.md` says to install with Homebrew.

### D6. Packages from one nfpm configuration

`packaging/nfpm.yaml` describes one package, `klenba`, holding:
- `/usr/bin/klenba`;
- `/usr/share/licenses/klenba/LICENSE` and `THIRD-PARTY-NOTICES`.

`packaging/package.sh <version> <dir>` runs nfpm, pinned, for each Linux architecture and each of `deb`, `rpm` and `archlinux`, mapping architecture names (`amd64`/`arm64`, `x86_64`/`aarch64`). nfpm signs the rpm packages and the pacman packages (`.sig`) with the release key (D8).

- *cargo-deb, cargo-generate-rpm and a PKGBUILD*: three tools and three descriptions of one package.

### D7. Repositories built in a directory, then synced to R2

Each repository has a script that works on a local directory, so it runs and is tested without credentials:
- `packaging/repo-apt.sh` adds the `.deb` files to a `pool/` and regenerates `dists/stable/` with `apt-ftparchive`. It signs `InRelease` and `Release.gpg`.
- `packaging/repo-rpm.sh` adds the `.rpm` files and runs `createrepo_c --update`. It signs `repomd.xml`.
- `packaging/repo-arch.sh` adds the packages and their `.sig` files, and runs `repo-add --verify --sign` for the `klenba` database of each architecture. nfpm can't sign pacman packages, so `package.sh` writes their `.sig` files with gpg.

Each runs in a container of its own distribution (`debian:stable`, `fedora:latest`, `archlinux:latest`), where its tools are native.

`dl.klenba.app` is laid out as:
- `/apt` (with `dists/` and `pool/`);
- `/rpm/<arch>/`;
- `/arch/<arch>/`;
- `/releases/<version>/` for tarballs and `SHA256SUMS`;
- `/klenba.asc` for the release key's public half.

A publish job works in three steps, with rclone pinned (`packaging/r2.sh`) and an R2 API token limited to the downloads bucket:
1. It downloads its repository's current state from R2. It copies from the bucket's root through a filter (`--filter '+ /apt/**' --filter '- **'`), not from the prefix itself: rclone fails on a prefix that doesn't exist yet, as on the first release.
2. It runs its script.
3. It uploads the new packages first, then `rclone sync`s the repository, so no index ever names a package that isn't there yet.

Every upload is marked `Cache-Control: no-cache`. Cloudflare caches what a custom domain serves, and a stale `Packages.gz` or `repomd.xml` after a release would break installs with hash mismatches. With `no-cache`, the edge checks each file with R2 before serving it.

The repositories keep every version's files. apt and dnf index them all; pacman's database lists only the newest, so older pacman packages stay for downgrading by hand (`pacman -U <url>`). The packages are a few MB, so there's no pruning for now.

`repo-add` writes `klenba.db` and `klenba.files` as symlinks, and a bucket keeps no links, so `repo-arch.sh` replaces them with copies. `apt-ftparchive release` goes through a temporary file, so `repo-apt.sh` sets its mode back to 0644.

- *Forgejo's package registries*: unreachable away from home.
- *Hosted services such as Cloudsmith or packagecloud*: they put the files outside Cloudflare, against the owner's requirement.

### D8. One RSA-4096 release key

One GPG key signs `SHA256SUMS`, the apt `InRelease`/`Release.gpg`, the rpm packages and `repomd.xml`, and the pacman packages and databases. RSA rather than Ed25519, because older rpm versions (RHEL 8's 4.14) can't verify EdDSA.

- The armored private key is the Forgejo secret `KLENBA_RELEASE_KEY`, with no passphrase. The secret store is what protects it.
- The public half is committed as `packaging/klenba.asc`, published at `/klenba.asc`, and its fingerprint is in `docs/client.md`.

### D9. The tap: a template filled and pushed to GitHub

`packaging/homebrew/klenba.rb` is the formula, with the version and SHA-256 as placeholders. It sets `depends_on :macos` and `license :cannot_represent`, and installs the binary.

The `homebrew` job fills it in, clones `https://github.com/klenba/homebrew-klenba` with `HOMEBREW_TAP_TOKEN`, and commits `Formula/klenba.rb` if it changed. The token is a fine-grained token with contents write on that one repository. Pushing the same version again changes nothing, so a re-run is safe.

### D10. The license and the notices

- A `LICENSE` file states the proprietary terms: the binaries may be downloaded and used free of charge, and everything else is reserved. The owner approves its wording (task 1.1).
- The workspace sets `license-file = "LICENSE"`. `deny.toml`'s `[licenses.private] ignore = true` stays, since the crates aren't published.
- `cargo about generate` (pinned) with `packaging/about.hbs` and `about.toml` writes `THIRD-PARTY-NOTICES` from the client's dependency tree. It accepts the same licenses as `deny.toml`.

### D11. Smoke tests install the way users do

After publishing, the `smoke` job runs one container each for `debian:stable`, `ubuntu:latest`, `fedora:latest` and `archlinux:latest`. Each:
1. adds the repository and key exactly as `docs/client.md` shows (the commands are extracted from the doc, so the doc is tested);
2. installs klenba;
3. checks that `klenba --version` names the tag's version and commit.

aarch64 packages get only `file` checks. The runners are x86_64, and an emulator is a dependency not worth adding.

Homebrew is checked by hand (task 6.2): the Mac runner runs as root, and Homebrew refuses to run as root.

### D12. Artifacts between jobs

The binaries, packages and downloads pass between jobs as workflow artifacts. GitHub's `actions/upload-artifact@v4` and `download-artifact@v4` refuse to run anywhere but github.com (`GHESNotSupportedError`, seen on the first run). The jobs therefore use Forgejo's forks, `https://code.forgejo.org/forgejo/upload-artifact` and `download-artifact` (`v4`), pinned by commit like `checkout`.

### D13. Ordering and re-runs

The jobs run in this order:
1. `release-check`, and the suite, alongside `build-linux` and `build-macos`;
2. `deploy-worker`, after the suite; and `package`, after the builds, which makes and signs the packages and downloads once for every publish job;
3. after both, `publish-files` (tarballs, `SHA256SUMS`, the key), alongside `publish-apt`, `publish-rpm` and `publish-arch`;
4. `smoke`;
5. `homebrew`.

Every publish step overwrites or re-indexes, so re-running a failed run finishes it. The tap is last, so it never points at a tarball that isn't there.

## Risks / Trade-offs

- [Pushing a tag deploys production] → only the owner tags; `CLAUDE.md` forbids agents to push tags; D2's checks stop a mistyped one.
- [Secrets on home runners: the Cloudflare tokens, the R2 key, the release key and the GitHub token] → each token is limited to what its job does. Release jobs run only for tags, and only the owner can push tags. The forge isn't reachable from outside, so nobody else can open pull requests.
- [aws-lc-sys under zig for aarch64 musl may not build] → task 2.2 proves it first. If it fails, aarch64 is dropped from this change and recorded, rather than replacing the cross toolchain.
- [A partly published release] → D13's order and re-runs.
- [The release key leaks] → rotate it: publish the new key, re-sign the repositories, and document the change. Users re-import the key once.
- [Releases need the home runners] → a release waits for them. Nothing is lost.

## Migration Plan

1. The owner's one-time setup (tasks 5.x).
2. The first release is `v0.1.0`, the current workspace version. It deploys the Worker, which is then the same commit as now plus the release work, and publishes the first clients.
3. Each computer then switches from its source build to the package manager (`docs/client.md`) and runs `klenba start` again, so the background sync runs the packaged klenba.

Rollback: delete a bad release's files and re-index by re-running the previous tag's publish jobs, or tag a fixed version.
