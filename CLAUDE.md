# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

klenba is a self-hosted, end-to-end-encrypted Dropbox alternative in Rust. Clients encrypt everything before upload; servers store data they cannot read. It runs live as a Cloudflare Worker at `https://api.klenba.app`, and can also run as a home server (Docker).

## Commands

The toolchain is pinned in `rust-toolchain.toml` (1.98.1). CI (`.github/workflows/ci.yml`) runs, and expects clean:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p klenba-rules --target wasm32-unknown-unknown
cargo check -p klenba-worker --target wasm32-unknown-unknown
cargo check -p klenba-billing-web --target wasm32-unknown-unknown
cargo check -p klenba-billing-cron --target wasm32-unknown-unknown
cargo deny check
```

`cargo deny check` needs the cargo-deny version that `ci.yml` names in `CARGO_DENY_VERSION`. It fails on a new RustSec advisory with no change in the repo; `cargo update -p <crate>` to the fixed version is the usual answer.

Single tests: `cargo test -p klenba-client --test sync_run <name>`, or `cargo test -p klenba-server --lib <filter>`.

The Worker's tests run it in workerd under Miniflare. They need Node.js, `worker-build` 0.8.7 and `npm ci` in `crates/klenba-worker`, and are `#[ignore]`d otherwise:

```sh
cargo test -p klenba-worker -- --ignored
```

With `KLENBA_WORKER_URL`, `KLENBA_ADMIN_TOKEN` and `KLENBA_BACKUP_KEY` set, they run against a deployed Worker instead (the `cloudtest` environment, `docs/server.md`).

`KLENBA_WRITE_VECTORS=1 cargo test -p klenba-core` regenerates `crates/klenba-core/vectors/format-v1.json` after a format change. Check that the diff only adds lines.

A release is the owner pushing a version tag `vX.Y.Z`: CI then deploys the live Worker and publishes the clients (`docs/server.md`, "Releasing"). Agents never push tags and never deploy. `npx wrangler deploy` by hand, in `crates/klenba-worker`, is the owner's, for emergencies. Any `[env.*]` in `wrangler.toml` must keep `routes = []`, because environments inherit `routes`, and a test deploy once took over `api.klenba.app`.

## Architecture

Crates, bottom up:
- `klenba-core`: the crypto and the formats (`docs/format.md`):
  - the key hierarchy and key bundle;
  - envelopes;
  - chunking;
  - encrypted metadata;
  - CBOR;
  - backups.

  `#![forbid(unsafe_code)]`. Its direct dependencies are limited to a reviewed list (`tests/dependency_policy.rs`).
- `klenba-protocol`: the HTTP API's types and limits (`limits.rs`), as `docs/protocol.md` describes them.
- `klenba-rules`: the server's rules (accounts, throttling, namespace sync, chunks), written once against storage traits (`store.rs`: `AccountStore`/`AccountTx`, `NamespaceStore`/`NamespaceTx`; `blob.rs`: `BlobStore`). It builds for native and wasm32.
- `klenba-server`: the home server. Axum, one SQLite database (sqlx), chunks on disk or in an S3 bucket.
- `klenba-worker`: the same rules on Cloudflare:
  - an Accounts Durable Object, and one Durable Object per namespace, each on its own SQLite;
  - chunk bytes in R2;
  - a front door (`front.rs`) that routes `/v1` to the objects.
- `klenba-client`: the `klenba` CLI and background daemon.
- `klenba-billing`: the hosted service's rules (`openspec/changes/hosted-service`): what a subscription's state does to a quota, the lapse, and the deletion pass, written against traits (payment provider, the admin API with its two credentials, mail, records) with fakes in `testing`. Its `cloudflare` feature has the D1 records and the fetch-based admin client.
- `klenba-billing-web`: the hosted service's public Worker, holding the provisioning token only. Its tests run it under Miniflare, like the API Worker's (`cargo test -p klenba-billing-web -- --ignored`). Deployed by the owner, never by a version tag.
- `klenba-billing-cron`: the hosted service's deletion Worker, a daily cron with no fetch handler and so no way in, holding the deletion token only; dry run unless its `DRY_RUN` is exactly `false`. Same tests and deployment as the web Worker.
- `klenba-api-conformance`: the HTTP API's black-box suite.

**Two servers, one set of rules.** Behaviour belongs in `klenba-rules`, and is tested by suites that every backend runs:
- `klenba-rules`' conformance cases (`conformance/`), run by `accounts_conformance!`/`namespace_conformance!` on SQLite, and inside the Worker through test routes, listed in `klenba-worker/src/conformance.rs` and `tests/workerd.rs`;
- `klenba-api-conformance`'s `api_conformance!`, run over HTTP against both servers (`klenba-server/tests/api.rs`, `klenba-worker/tests/api.rs`).

A new rule gets a case in one of these, registered for both backends. Atomicity differs by backend: per transaction on SQLite, per call on a Durable Object (`call::in_call`). A Durable Object's SQLite takes at most 100 bound parameters and 2 MB per value, so batched reads pass IDs as one JSON parameter (`json_each`/`unhex`; `store::BATCH`).

**The Worker** never panics in request paths: a panic kills the isolate. Its test-only routes (`/__conformance/*`, `/__test/<instance>/…`, `/ns/*`) exist only with the `conformance` feature, and answer only with the admin token in `X-Klenba-Test-Token`. Each object records schema versions and runs ordered migrations at start (`sql::migrate`); append migrations, never edit one.

**The client's sync** (`crates/klenba-client/src/sync/`):
1. `pull` reads the changes feed into `state`, a local SQLite.
2. `scan` reads the folder; `plan::match_local` pairs what is on disk with synced entries.
3. `plan::plan` merges local, synced and remote trees into a target and steps.
4. `apply` carries the steps out, recording progress after each, so an interrupted run is finished by the next.

The folder's `.klenba/` directory holds downloads in progress and stashed items. The daemon (`daemon/`) drives cycles from a pure state machine (`machine.rs`), tested with a fake clock. Its inputs are folder events, server commits, the clock, and network changes while offline.

**Docs are tested.** Tests keep the docs and the code agreeing:
- `klenba-protocol/tests/protocol_doc.rs` checks the limits and error codes in `docs/protocol.md`;
- `client_doc.rs` and `server_doc.rs` run every command shown in `docs/client.md` and `docs/server.md`;
- the client's exit-code table is tested against `docs/client.md`.

Change the doc with the code.

## Conventions

- Commits are plain prose, with no co-author or AI attribution lines.
- Work goes through draft PRs: branch from `main`, push, and open a draft PR whose body says `Closes #N` for its issue. Never merge it and never push to `main`: the owner marks it ready and merges. Only the owner pushes to `main` directly, for a release's version commit.
- The workspace has 500+ native tests; run the affected crate's tests before the whole suite.
- Before every push that changes code, run all of CI's checks above locally (format, clippy, `cargo test --workspace`, both wasm32 checks), plus `cargo test -p klenba-worker -- --ignored` when the Worker or a crate it is built from changed. Push only when every one passes. CI confirms; it is not where tests are first run. A push that changes only `docs/` needs `cargo test --workspace`, which checks the docs. Every push needs `cargo deny check`, since CI runs it whatever changed. The `pre-push` hook in `.githooks/` runs exactly this; enable it once per clone with `git config core.hooksPath .githooks`.

## Agent skills

### Issue tracker

Tickets are GitHub issues on the org project **klenba** (`github.com/orgs/klenba/projects/1`). The issue comes first; its OpenSpec change under `openspec/changes/` is created when the owner names the issue to work on, on the branch of its draft PR, and the work is iterated in the change. Status runs Backlog → Ready → In progress → In review → Done. Work only on the issue the owner names; claim it (In progress, and a comment naming the branch and the change) before you branch, set In review when the draft PR is finished and CI is green, and never set Done yourself. See `docs/agents/issue-tracker.md`, which has the commands. The OpenSpec CLI runs through mise: `mise exec node@24.15.0 -- openspec <command>` (for example `validate <change> --strict`).

### Triage labels

The five default triage labels, as GitHub labels on the issues. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `CONTEXT.md` and `docs/adr/` at the repo root, created lazily (neither exists yet). See `docs/agents/domain.md`. The current behaviour contracts are the specs in `openspec/specs/`.
