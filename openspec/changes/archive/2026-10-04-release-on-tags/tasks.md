# Tasks

## 1. License and notices

- [x] 1.1 Add `LICENSE` with the proprietary terms (design D10), and set `license-file = "LICENSE"` in `[workspace.package]` and each crate. The owner approves the wording before this is ticked. Verify: `cargo deny check` passes, and `cargo metadata` shows the license file for `klenba-client`.
- [x] 1.2 Add `packaging/about.toml` and `packaging/about.hbs` for cargo-about, accepting the same licenses as `deny.toml`, and `packaging/notices.sh`, which downloads cargo-about (pinned, SHA-256 checked) and writes `THIRD-PARTY-NOTICES` for `klenba-client` (D10). Verify:
  - locally, the file names `rustls`, `sqlx` and `keyring`, with their license texts;
  - it runs in the `rust:1.98.1` container, as CI will.

## 2. Builds on every push to `main`

- [x] 2.1 Add the `release-check` job to `ci.yml` (D2): it runs on tags only, and checks that the tag equals `v` + the workspace version and that the commit is on `main`. Verify:
  - the checking script runs locally: it passes for `v0.1.0` at a commit on `main`, and fails, naming both, for `v0.1.1`;
  - `ci.yml` still runs unchanged on a branch push (watch the run through the API).
- [x] 2.2 Add the `build-linux` job (D4): pinned zig and cargo-zigbuild, `safe.directory`, both musl targets, the `file` checks, the x86_64 `--version` check, and the binaries uploaded as artifacts. It runs on pushes to `main` and on tags. Verify:
  - first locally: `cargo zigbuild` builds both targets, and the x86_64 binary prints `klenba 0.1.0 (<commit>)` inside `debian:stable`, `fedora:latest` and `archlinux:latest` containers. If aarch64 doesn't build, stop and record it under `## Comments` (design, Risks);
  - then the job passes on a push to `main`.
- [x] 2.3 Add the `build-macos` job (D5) on `macos-arm64`: both Darwin targets, `lipo`, the `lipo -archs` and `--version` checks, and the binary uploaded as an artifact. Verify: the job passes on a push to `main`, and its log shows `x86_64 arm64`.

## 3. Packages and repositories, built locally

- [x] 3.1 Add `packaging/nfpm.yaml` and `packaging/package.sh` (D6). The script writes `.deb`, `.rpm` and `.pkg.tar.zst` packages for both architectures, holding the binary, `LICENSE` and `THIRD-PARTY-NOTICES`, and signs the rpm and pacman packages with a given key. Verify locally with a throwaway key and the 2.2 binaries: `dpkg-deb -c`, `rpm -qpl` and `tar -tf` list the three files, and `rpm -K` checks the signature with the throwaway public key.
- [x] 3.2 Add `packaging/repo-apt.sh`, `repo-rpm.sh` and `repo-arch.sh` (D7). Each adds packages to a repository directory, keeps what's already there, and signs it. Verify each locally, in its own distribution's container, with a throwaway key:
  - build a repository from version `0.1.0`;
  - serve it with `python3 -m http.server`;
  - from a clean container of that distribution, add it with signature checking on, install klenba, and see `--version`;
  - add a rebuilt `0.1.1` package and upgrade to it;
  - corrupt one package and see the install refused.

## 4. Docs and conventions

- [x] 4.1 `docs/client.md`: an "Install" section near the top, with:
  - Homebrew on macOS;
  - adding the repository and key, then installing, for Debian/Ubuntu (apt), Fedora (dnf) and Arch/Omarchy (pacman), each in its own ```sh block;
  - verifying a tarball against `SHA256SUMS`;
  - switching from a source build: install the package, then `klenba start`.

  The key's fingerprint goes in with the key itself (task 5.2). The Fedora repository file is `packaging/klenba.repo`, published at `/rpm/klenba.repo`. Verify: `client_doc` passes. Task 6.3 checks that the D11 extraction finds one block per distribution.
- [x] 4.2 `docs/server.md`: "Releasing" under "Running on Cloudflare": bump the version, tag, push the tag, what runs and in what order, re-running a failed release, and rolling back (D3, D13). Add `docs/release-setup.md`: the owner's one-time setup (tasks 5.x). Update `CLAUDE.md`: deploys happen when the owner pushes a version tag; agents never push tags or deploy; a hand deploy is for emergencies. Verify: `server_doc` passes.

## 5. The owner's one-time setup

- [x] 5.1 (Owner) On Cloudflare:
  - create the R2 bucket `klenba-downloads`, give it the custom domain `dl.klenba.app`, and check that `curl -I https://dl.klenba.app/` answers;
  - create an R2 API token with write access to that bucket only;
  - create an API token that can deploy the Worker.

  Set the Forgejo secrets `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY`.
- [x] 5.2 (Owner) Create the RSA-4096 release key as `docs/release-setup.md` shows. Set its private half as the secret `KLENBA_RELEASE_KEY`, and commit its public half as `packaging/klenba.asc`, with its fingerprint in `docs/client.md`.
- [x] 5.3 (Owner) Create the GitHub repository `klenba/homebrew-klenba` (public, empty), and a fine-grained token with contents write on it alone, set as the secret `HOMEBREW_TAP_TOKEN`.

## 6. Release jobs and the first release

- [x] 6.1 Add `deploy-worker` (D3) and the publish jobs `publish-files`, `publish-apt`, `publish-rpm` and `publish-arch` (D7, D13) to `ci.yml`, on tags only. They use the scripts from groups 1 and 3, and the order D13 gives. Verify before any tag:
  - `ci.yml` parses (`forgejo-runner validate` or a branch push that runs only the non-tag jobs);
  - each publish job's script runs locally against a scratch directory, with the rclone steps left out.
- [x] 6.2 Add `packaging/homebrew/klenba.rb` and the `homebrew` job (D9). Verify locally: the filled formula passes `ruby -c`, and `packaging/homebrew.sh` refuses a malformed SHA-256. Installing it with Homebrew needs its tarball on `dl.klenba.app`, which only a release publishes, and Homebrew won't run as root on the Mac runner, so the owner installs it at the first release (6.4).
- [x] 6.3 Add the `smoke` job (D11), which extracts the install commands from `docs/client.md`. Verify: run its script locally against the 3.2 test repositories, served locally, with `dl.klenba.app` swapped for the local address.
- [x] 6.4 (Owner) Release `v0.1.0`: `git tag v0.1.0 && git push origin v0.1.0`. Check that every job passes, `curl https://api.klenba.app/v1/health` reports the tag's commit, and the smoke job passes. Install klenba with pacman on the Omarchy computer and with Homebrew on the Mac, then run `klenba start` on each. Record the result under `## Comments` in `proposal.md`.
