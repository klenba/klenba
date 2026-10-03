# Proposal

Status: ready-for-agent

## Why

Every item a sync leaves out gets a line of its own, every cycle: in `klenba status`, in `klenba sync`'s report, and in the daemon's log. On the owner's Mac, a folder with 3572 symbolic links made `klenba status` print 3572 lines saying `not synced, symbolic links are not synced`, which buried everything else it says.

## What Changes

- **One line per reason, not per item.** `klenba status` and `klenba sync` group what was left out by why. One item keeps its line (`what?.txt: not synced, the name contains '?'`). Several become one line with the count and an example: `not synced, symbolic links are not synced: 3572 items, such as Code/app/node_modules/.bin/tsc`.
- **Every item on request.** `klenba status --skipped` and `klenba sync --skipped` list each item on its own line, as before. A grouped status says the flag is there.
- **The log groups too.** The daemon logs what newly goes unsynced the same way, one line per reason, instead of a line per item.
- **Not here:**
  - hiding expected kinds, such as symbolic links;
  - whether skipped symbolic links should make `klenba sync` exit non-zero;
  - changing what is skipped.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `client-sync`: the report groups skipped items by reason, and `--skipped` lists each one.
- `client-account`: `klenba status` shows the background sync's skipped items grouped by reason, and `--skipped` lists each one.
- `background-sync`: the log groups newly skipped items by reason.

## Impact

- `crates/klenba-client`:
  - a skipped item becomes a path and a reason (`sync::skipped`), made by the scan and apply steps;
  - `Report::lines`, `sync::status::describe` and the daemon's log group them;
  - `--skipped` on `status` and `sync`;
  - the daemon's `status.json` keeps the items as `not_synced`. A file from an older daemon still reads, without its list.
- `docs/client.md`: what status says about items not synced.
- No server or protocol change.
