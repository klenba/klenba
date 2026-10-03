# Tasks

## 1. Skipped items grouped by reason

- [x] 1.1 Add `sync::skipped`: `NotSynced { path, why }`, shown as `<path>: <why>`, and `summarize`, which groups items by `why` in the order first seen. A group of one is its item's line; several are `<why>: <n> items, such as <first path>`. Have the scan (`Skipped::describe`), the content reads in `run.rs` and every apply step make `NotSynced` instead of strings. Verify with unit tests of `summarize`: one item, several for one reason, several reasons kept in order, and that every path is kept for the full list.
- [x] 1.2 Group the outputs:
  - `Report::lines` groups, or lists every item with `klenba sync --skipped`;
  - the daemon's `status.json` keeps `not_synced` (an older daemon's file reads, with an empty list), and `describe` groups it under the background sync line, adding that `klenba status --skipped` lists every one when a group has several, or lists every one with `--skipped`;
  - the daemon logs newly skipped items grouped, comparing with the cycle before through a set.

  Update `docs/client.md`. Verify:
  - unit tests in `sync/status.rs` for a grouped status, the `--skipped` hint, and the full list;
  - a `sync_run` test with three symbolic links: one report line, and three with `--skipped`;
  - `cargo test -p klenba-client`, `client_doc`, clippy and fmt pass.
