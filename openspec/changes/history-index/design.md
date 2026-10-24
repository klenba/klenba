# Design

## Context

Every browsing question replays the history. `Tree::apply` clones each revision into a map,
and the lookups do it more than once: `kind_at` once, `file_history` twice, `items` twice
and `timeline` once, with a path search (`Tree::find`, `is_inside`) per revision.
Measured on 243,000 revisions: 0.2 s to list a folder, 0.7 s for a file, 0.4 s for a
folder's changes, 1 s for 30,000 deletions in one folder (`items` scans every held name for
each name that goes away). The TUI keeps results until the history changes (2815a21), so
only a first visit is slow.

## Goals / Non-Goals

**Goals:**
- A first visit takes milliseconds on 243,000 revisions, for a folder of hundreds of files
  and for any file.
- The answers are the ones replaying gives, proven by a test, not by reading code.
- The code that changes the user's folder is not touched.

**Non-Goals:**
- No prewarming; no change to `klenba history` or `klenba restore`; no server, protocol,
  format or local-state change.
- No promise for a folder with a hundred thousand files below it: its changes are
  inherently that many revisions.

## Decisions

**D1. Filter, then run today's code.** Rewriting `items`, `file_history` and `timeline`
over an index would be three new implementations to keep equal to three old ones. Instead
an index answers one question: *which revisions can affect this answer?* Those revisions,
kept in their original order, are passed to the existing functions. Whatever the existing
function computes over the subsequence is what it computes over the whole history, if the
subsequence holds every revision that influences the answer. That is the only thing the
equivalence test has to prove.

**D2. What influences an answer.** For a path, the entries that ever held a name slot on
the way to it (`Tree.children` at each prefix), every revision of those entries (they take
and leave the slots), the entries ever directly in the folder for a listing, everything
ever below the folder for its changes (`timeline` counts a change at any depth), and the
parents of every included revision, up to the root, because `Tree::path` names where a
move went. An unrelated entry never held a slot on the path, so it cannot change which
entry `find` returns. The index records slot holders from a real `Tree` during its one
build pass, so that includes the way `Tree` overwrites a slot, not a model of it.

**D3. The index.** One pass over the history builds, with positions into it:
- `by_entry`: each entry's revisions;
- `by_parent`: for a folder, the revisions saved with it as the parent;
- `slots`: for (folder, normalized name), each change of who holds it.

`HistoryIndex::relevant(kind of question, path) -> Vec<&Revision>` walks `slots` down the
path (binary search by position for who held it when), then closes over `by_entry`,
`by_parent` and the parents. Memory is a few words per revision plus the normalized
names; it is measured before the change lands.

**D4. Built where the history is fetched.** `Snapshot` gains the index; `run::snapshot`
builds it after the fetch, in the same job, so the loading panel covers it and the screen
never builds it. Tests that make a `Snapshot` from revisions use a constructor that builds
it.

**D5. The commands keep replaying.** One call of `klenba history` or `klenba restore`
replays once, which is what building the index costs, so an index gains nothing there, and
`restore` is the code that moves files. Both stay as they are. They are also the reference
the test compares with, so a mistake in the index shows as a difference, not as a changed
restore.

**D6. The quadratic check.** `browse::items` asks `holds.values().any(..)` for each name
that goes away. A count per held name replaces it. That function is used only by the TUI,
and its tests stay.

## Risks / Trade-offs

- [A revision that matters is left out of the subsequence, and the answer differs] →
  the generated-history comparison (thousands of histories, every path ever used, all
  three lookups), plus the reference staying in the tree so the comparison cannot go stale.
  A difference found there blocks the change.
- [The index costs memory and a second or so to build] → measured on the 240,500-revision
  history and on the real account's size before landing; built under the loading panel.
- [A large folder is still slow] → true for a folder with very many files below it; the
  design says so, and the spec asks for time proportional to what is looked at.
- [Two ways to look things up] → the index only selects revisions; the logic exists once.

## Open Questions

- Whether memory is acceptable: decided by the measurement in task 1.4, not before.

## Results

Measured on 240,502 revisions (500 folders of 480 files), release build:

| | Replaying | Index |
|---|---|---|
| Build | | 140 ms, about 87 MB more memory |
| List a folder of 480 files | 236 ms | 1.9 ms |
| A file's versions | 704 ms | 0.03 ms |
| A folder's changes | 449 ms | 0.5 ms |

On the screen: loading builds the index (143 ms); opening takes 2 ms (it was 615 ms); entering a
folder takes 1.9 ms (it was 888 ms); moving to a file or a folder takes at most 0.6 ms.

The comparison with replaying found two mistakes in the first version of the index, both in
the walk down a path (an entry that held a name at two levels of one path was left out of the
second, and an entry on the way to a folder was never searched for what is below it). Both
are fixed and the generated-history test now covers them. 20,000 generated histories
(882,000 revisions) agree with replaying on every lookup: run it with `cargo test
--release -p klenba-client --lib -- --ignored thorough`; the normal run uses 500.

## Memory

The numbers above left out the whole process. Measured on the owner's account (243,000
revisions) with the real `klenba tui`, resident memory:

| | First version | Now |
|---|---|---|
| After loading | 563 MB | 205 MB |
| After 1 refresh | 1.0 GB | 324 MB |
| After 2 refreshes | 1.36 GB | 352 MB |
| After 5 refreshes | (3.9 GB seen by the owner) | 408 MB |

Two causes, both found by measuring and not guessed at:
- `State::history()` read every row of the database before turning them into revisions.
  It reads a page of 5,000 at a time now. The rows took several times the memory of the
  revisions, and the allocator kept it.
- Each refresh ran on a different thread of the runtime's pool, and a thread's freed memory
  is kept for that thread. With one arena (`MALLOC_ARENA_MAX=1`) the growth levelled off,
  which showed the cause. The screen's jobs now run, one after another, on one thread of
  their own, so each refresh reuses what the last gave back.

It still creeps a little with each refresh (about 30 MB) and peaks while the old history and
the new one are both held, so a refresh briefly needs about twice the steady size. Dropping the
old history first would avoid that, at the cost of an empty screen if the refresh then
failed; it is not done.
