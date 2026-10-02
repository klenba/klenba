# Tasks

## 1. Stopping the home server

- [x] 1.1 Stop `serve` on Ctrl-C or SIGTERM, and end `wait`s in flight when it stops (design D1). Add a line to `docs/server.md`'s Docker install saying `docker stop` stops the server cleanly. Verify:
  - a test that starts the `klenba-server` binary on a temporary data directory, holds a 60-second `wait` open, and sends SIGTERM: the wait answers no namespaces changed at once, and the process exits with success within 5 seconds;
  - the existing server tests pass.

## 2. Naming what a restore changes

- [x] 2.1 Keep paths in the restore plan's summary, and name them in `describe` (D2). Verify:
  - unit tests of `describe`: the three kinds named and sorted, 10 named, then "and N more";
  - the plan's existing tests, updated for paths in place of counts;
  - the restore flow's tests still pass.

## 3. CI

- [ ] 3.1 Push, and verify all four CI jobs pass on the last pushed commit.

## 4. With the owner

- [x] 4.1 Install the new client, and preview a restore of the owner's folder at `2026-10-01 08:04`, declining: it names `split-check-2026-10-01.bin`. Record the result here.

  Done 2026-10-02: installed at `~/.local/bin/klenba`. The preview, with no answer given, said "2 files brought back" and named them, `r2-check.bin` and `split-check-2026-10-01.bin`: the owner had deleted both since. It changed nothing.
