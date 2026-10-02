# Proposal

## Why

A code review on 2026-10-02 (`docs/review-2026-10-02.md`) found four faults that reach the live Worker at `api.klenba.app`, or the owner's files. Each was checked against the code. Three of them are in code the Worker shares with the home server:

- **Anyone can take the Worker down.** It reads every request body except an upload's whole, before routing, authentication or the 16 MiB limit. A few anonymous requests with bodies of up to 100 MB each fill the isolate's 128 MB, which fails every request in flight.
- **`klenba logout` can delete the owner's files.** A sync moves items it is about to move aside, into `.klenba/tmp/move-*`, and puts them back on its next run. Logout deletes the whole `.klenba`. After a sync stopped at the wrong moment, the files parked there are lost, although the spec promises logout never touches the synced files.
- **Any failed login stores its username, of any length.** `login`, `recover` and `recovery_bundle` never check the username, and a failure is recorded under it. A 16 MiB username is 16 MiB written per anonymous request.
- **A commit can create the root as an entry.** The root has no row, so `create` with its ID passes the existence check. Clients rely on every live entry having a live folder above it, and that breaks.

## What Changes

- **The Worker refuses a body over the limit before holding it.**
  - A declared length over 16 MiB is answered 413, with the body passed through without being kept.
  - A body without a declared length is read until it passes the limit, then refused the same way.
  - Uploads already stream, and are unchanged. The home server already limits bodies while reading them.
- **`klenba logout` puts back what an interrupted sync parked, before deleting `.klenba`.**
  - It uses the sync's own recovery, locally, so it works with `--force` too.
  - Anything that cannot go back makes logout refuse, naming where it is, even with `--force`.
  - Deleting the sync state never deletes a stash that still holds anything.
- **A username that no account could have is answered as an unknown one,** and nothing is stored under it. The failure still counts against the client's address.
- **The root can never be created:** a `create` with the root's ID fails with `exists`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`: request bodies over the limit are refused before they are held, on both servers.
- `accounts`: login throttling stores nothing under a username no account could have.
- `namespace-sync`: the tree rules refuse creating the root.
- `client-account`: logout puts back parked files, and refuses rather than lose any.

## Impact

- `crates/klenba-worker`: reading bodies (`lib.rs`, `body.rs`), with tests under Miniflare.
- `crates/klenba-rules`: `accounts.rs` and `throttle.rs` for usernames, and `namespace/commit.rs` for the root. The shared API suite and the rules' conformance cases gain cases, so both servers are tested.
- `crates/klenba-client`: `account.rs`'s logout and `sync/mod.rs`'s `forget`, with the stash recovery usable without a sync run.
- `docs/review-2026-10-02.md`: committed with the change, as its source.
- Deploying: the owner redeploys the Worker, and installs the new client.
