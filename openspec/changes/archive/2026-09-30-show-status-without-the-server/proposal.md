# Proposal

## Why

`klenba status` asks the server for the storage used, and fails outright when the server can't be reached ("the server returned an error (502)" while the server was down for an upgrade). That is when people most need it: the account, this computer and what the background sync is doing are all known locally.

## What Changes

- When the server can't be reached, `klenba status` still shows the account, the server, this computer's name and ID, and the background sync's state, from this computer's own records. In place of the storage it says the server can't be reached right now, and why. It exits successfully, having shown the status.
- Other failures are unchanged: a revoked device or a missing key still fails as before.
- No design document: the change is confined to one command, with no new dependency, data model or technical decision to record.

## Capabilities

### New Capabilities

None.

### Modified Capabilities
- `client-account`: `klenba status` shows what it knows locally when the server can't be reached.

## Impact

- `crates/klenba-client/src/account.rs` (`status`), and the tests that call it.
