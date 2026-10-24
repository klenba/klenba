Status: needs-triage

# Proposal

## Why

`klenba tui` lags on a real account. Every first visit to a folder or file replays the whole
history: on 243,000 revisions (the owner's account) and a synthetic history of 240,500
revisions in 500 folders, release build, a folder's listing takes 0.2 s, a file's versions
0.7 s, a folder's changes 0.4 s, and opening the screen 0.6 s. A folder where 30,000 files
were deleted takes 1 s to list, and the time grows with the square of the count. The screen
already keeps what it has worked out (2815a21), so a second visit is instant, but each first
visit stalls. Warming every folder and file in the background cannot work: about 47 hours
for the files alone. Each lookup has to read only the revisions it concerns.

## What Changes

- A `HistoryIndex`, built once while the history loads (off the screen's thread, under the
  loading panel): for each entry its revisions, for each folder the entries ever directly
  in it, and for each name slot (folder and normalized name) who held it and when.
- Lookups that use it: a folder's listing, a file's versions, a folder's changes. Each
  collects the revisions that can affect its answer, in order, and runs today's functions
  (`browse::items`, `versions::file_history`, `timeline::timeline`, `versions::kind_at`) on
  just those. The answer is the same by construction; a test proves it.
- The TUI uses the indexed lookups. `klenba history` and `klenba restore` do not: a one-shot
  command gains nothing from an index, which costs one replay to build, and `restore` is the
  code that changes the folder.
- `browse::items` stops being quadratic in the deletions in one folder.
- Not in this change: prewarming, any change to what `klenba history` or `klenba restore`
  print or do, and any server, protocol, format or local-state change.

## Capabilities

### New Capabilities
- `history-lookup`: how the history is looked up for browsing: the answers are what
  replaying the history gives, and a lookup reads only the revisions it concerns.

### Modified Capabilities

None. `client-history` keeps its contract.

## Impact

- `crates/klenba-client`: `history/index.rs` (new); `browse.rs` (the quadratic check);
  `Snapshot` carries the index, built in `run::snapshot`; the `tui` module uses the
  indexed lookups.
- Memory: the index adds a few words per revision. It is measured on 243,000 revisions
  before the change lands.
- Depends on `history-tui`, which creates the `client-tui` capability and the TUI module.
  This change applies after it, or with it.
- No server, protocol or format change; no Worker redeploy.
