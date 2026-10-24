## 1. Measure and build the index

- [x] 1.1 Add an `#[ignore]` benchmark test that builds the 240,500-revision history and prints the time of each lookup and of the index build, release build
- [x] 1.2 `history/index.rs`: `HistoryIndex::build` (one pass over a `Tree`): `by_entry`, `by_parent`, `slots`; unit tests on small histories
- [x] 1.3 `HistoryIndex::relevant` for a file, a folder's listing and a folder's changes, with the parents closure; unit tests for rename, move, reused name, case-different name, deleted folder, unreadable revision
- [x] 1.4 Measure the index's memory and build time on the 240,500-revision history; stop and report if either is not acceptable

## 2. Prove it gives the same answers

- [x] 2.1 A generator of histories (seeded, no new dependency) with renames, moves between folders, deletions, reused names, case-different names, deleted folders and unreadable revisions
- [x] 2.2 A test comparing, for thousands of generated histories and every path ever used in each, the indexed and the replayed `kind_at`, `file_history`, `items` and `timeline`; it must also find a deliberately broken filter (a test of the test)
- [x] 2.3 A test that a file with three versions in a 240,000-revision history examines fewer than 100 revisions

## 3. Use it

- [x] 3.1 `browse::items`: replace the held-name scan with a count per name; a test with 30,000 deletions in one folder under a generous time bound (a debug build finishes in well under it, a scan for each name does not), and the counted listing equal to the scanning one on generated histories
- [x] 3.2 `Snapshot` carries the index, built in `run::snapshot`; a constructor for tests; the TUI's `Known` and `State` use the indexed lookups
- [x] 3.3 The existing TUI and history tests pass unchanged; `klenba history` and `klenba restore` output is unchanged (their tests pass)
- [x] 3.4 Time the screen on the 240,500-revision history: first visit to a folder and to a file, and opening; record the numbers in the design
- [x] 3.5 Memory, found by the owner running it on their account (1.46 GB after two refreshes, 3.9 GB after a few): read the history from the database a page at a time, not every row at once, and run the screen's jobs on one thread; measured on the real account in a real terminal

## 4. Finish

- [ ] 4.1 Run all of CI's checks locally (`.githooks/pre-push`), then try it on the owner's account and report the felt speed
