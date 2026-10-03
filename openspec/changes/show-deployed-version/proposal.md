# Proposal

Status: ready-for-agent

## Why

Nothing says which code is running. `klenba --version` prints `klenba 0.1.0`, which has never changed, and the Worker at `api.klenba.app` reports no version at all. After a commit there is no way to tell whether the live Worker has it, whether a computer's `klenba` has it, or whether the background sync is still running an older copy. That copy can be older because `klenba start` copies klenba into an app on macOS, and a running daemon keeps its program until it restarts.

## What Changes

- **Each build records its commit.** The client and the Worker each record the git commit they were built from, such as `8c57aad`. A build from a tree with uncommitted changes adds `-dirty`. A build without git says `unknown`.
- **The Worker says which commit it runs.** The public `GET /v1/health` answers `{"status": "ok", "version": "8c57aad"}`. `curl https://api.klenba.app/v1/health` shows what is live, and `git log 8c57aad..main` shows what is not yet deployed.
- **`klenba --version`** prints the commit too: `klenba 0.1.0 (8c57aad)`.
- **`klenba status`** shows this klenba's commit and the server's (`unknown` when the server can't be reached or doesn't report one). When the background sync runs a different klenba from the one asked, it says so, and that `klenba start` restarts it on this one.
- **Docs:** `docs/protocol.md` (health), `docs/client.md` (`--version`, `status`) and `docs/server.md` (checking what is deployed).
- **Not here:**
  - the home server, which is due to be retired: its health answer leaves `version` out;
  - version numbers or tags: the commit is the version;
  - tagging deploys inside Cloudflare (`wrangler deploy --tag`): the Worker's own answer is what counts.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`: a server on Cloudflare reports the commit it was built from in its health answer.
- `client-account`: `klenba --version` and `klenba status` show the client's commit, the server's, and a background sync running a different klenba.

## Impact

- One build script shared by `klenba-client` and `klenba-worker`, which runs `git` at build time. Neither crate gains a dependency.
- `klenba-protocol`: `HealthResponse` gains an optional `version`. Old clients ignore it, and new clients take a missing one as unknown, so either side can be updated first.
- `klenba-worker`: `front.rs` answers health with its version.
- `klenba-client`: `--version`; `status` asks the server's health; the daemon's `status.json` records its version.
- The live Worker reports its version from its next deploy, which the owner runs.

## Comments

- 2026-10-03: the owner deployed `6c73bf4` from a clean `main`. `curl https://api.klenba.app/v1/health` answers `{"status":"ok","version":"6c73bf4"}`, matching `git rev-parse --short HEAD`.
