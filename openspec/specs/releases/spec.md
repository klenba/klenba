# releases Specification

## Purpose
Ships klenba from one action of the owner's, a version tag: the Worker deployed to Cloudflare, and the client built for macOS and Linux and published where package managers install and update it, all from the tested commit.

## Requirements

### Requirement: A version tag releases
A tag `vX.Y.Z` pushed to the forge SHALL release klenba when `X.Y.Z` is the workspace version and the tagged commit is on `main`, and only after the full CI suite has passed on that commit. Any other tag, a version that doesn't match, a commit not on `main`, or a failing suite SHALL release nothing: no deploy, no upload, no tap change.

#### Scenario: A release
- **WHEN** the owner sets the workspace version to `0.2.0`, commits it to `main`, and pushes the tag `v0.2.0` on that commit, and the suite passes
- **THEN** the Worker is deployed, and version `0.2.0` of the client is published for every platform

#### Scenario: The wrong version
- **WHEN** the tag `v0.3.0` is pushed while the workspace version is `0.2.0`
- **THEN** CI fails before deploying or publishing anything, saying the tag and the version differ

#### Scenario: A failing suite
- **WHEN** a test fails on the tagged commit
- **THEN** nothing is deployed or published

### Requirement: The Worker deploys first
A release SHALL deploy the Worker to `api.klenba.app` from the tagged commit, and then check that `GET /v1/health` answers `version` equal to that commit, abbreviated. Until it does, the release SHALL publish no client. A deploy SHALL never change which domain the Worker serves.

#### Scenario: Deployed
- **WHEN** a release of commit `8c57aad` deploys the Worker
- **THEN** `curl https://api.klenba.app/v1/health` answers `"version": "8c57aad"`, and the release goes on to the clients

#### Scenario: The deploy doesn't take
- **WHEN** the Worker's health still reports another version after the deploy
- **THEN** the release fails, and no client is published

### Requirement: Builds
Every release SHALL build the client for macOS as one universal binary (Apple silicon and Intel) and for Linux as static binaries for x86_64 and aarch64, which need no system library and run on any distribution. Each build SHALL report `klenba X.Y.Z (<commit>)` for the release's version and commit, and never `-dirty` or `unknown`. The same builds SHALL run on every push to `main`, without publishing anything.

#### Scenario: A Linux build runs anywhere
- **WHEN** the x86_64 Linux build of a release is run on Debian, Ubuntu, Fedora and Arch
- **THEN** `klenba --version` prints the release's version and commit on each

### Requirement: Downloads on Cloudflare
A release SHALL publish its files on `https://dl.klenba.app`, served from Cloudflare R2, and nowhere on the forge:
- a tarball per platform;
- a `SHA256SUMS` file, signed with klenba's release key;
- the release key's public half.

Every tarball and package SHALL contain klenba's license and the notices of the third-party code built into it.

#### Scenario: Checking a download
- **WHEN** someone downloads a release's tarball and `SHA256SUMS`, and verifies them with the published key
- **THEN** the signature and the checksum both verify

### Requirement: Package repositories
A release SHALL publish signed package repositories on `dl.klenba.app`: apt for Debian and Ubuntu, dnf for Fedora, and pacman for Arch and Omarchy, each for x86_64 and aarch64. Each repository SHALL keep the earlier versions' packages (pacman's database lists only the newest, as pacman's databases do). Once a computer has added a repository and klenba's key, the system's package manager SHALL install klenba, and upgrade it to each new release, with signature checking on.

#### Scenario: Installed with apt
- **WHEN** a Debian or Ubuntu computer adds klenba's apt repository and key as `docs/client.md` shows, and runs `apt install klenba`
- **THEN** `klenba --version` prints the newest release

#### Scenario: Upgraded with pacman
- **WHEN** an Omarchy computer with klenba installed from its repository runs `pacman -Syu` after a new release
- **THEN** klenba is upgraded to the new release

#### Scenario: A tampered repository
- **WHEN** a repository's index or package doesn't match klenba's signature
- **THEN** apt, dnf or pacman refuses to install from it

### Requirement: Homebrew
A release SHALL update the formula in the GitHub tap `klenba/homebrew-klenba` to the new version, downloading the macOS tarball from `dl.klenba.app` and checking its SHA-256. The tap SHALL hold the formula only, never a binary.

#### Scenario: Installed with Homebrew
- **WHEN** someone runs `brew install klenba/klenba/klenba` on a Mac, Apple silicon or Intel
- **THEN** `klenba --version` prints the newest release

#### Scenario: Upgraded with Homebrew
- **WHEN** a new release is published and the owner runs `brew upgrade klenba`
- **THEN** klenba is upgraded to it

### Requirement: Finishing a failed release
Running a release again for the same tag SHALL finish what a failed run left undone, without breaking what it already published. A release SHALL publish in order: the Worker, then the downloads and repositories, then the tap. A failure therefore never leaves the tap pointing at files that aren't there.

#### Scenario: Re-run after a failure
- **WHEN** a release failed while publishing the repositories, and its jobs are run again
- **THEN** the repositories, the downloads and the tap all end up at the release's version
