# Design

## Context

How a cycle reads the folder today (`run.rs` `scan_and_read`, `scan.rs`, `plan.rs`):

- `scan` walks the folder. An item it skips goes into `Scan::skipped` (path text and reason) and not into `Scan::items`. So `match_local` never sees it, and the merge's `(Some(base), None, Some(remote))` arm takes the synced entry as deleted here.
- `scan` reaches a skipped folder's contents only if it lists them, and it never lists a skipped folder. So every synced entry below one looks deleted too.
- A subfolder that `read_dir` cannot list returns an error from `walk`, which fails the whole scan, and with it the cycle.
- A file the scan found, but whose contents `read_content` cannot read, stays in the local tree with `content: None`. `plan` then treats it like a busy file: its content is taken as synced and `record` writes nothing for it. The server side is not held, though, so another computer's change to it is downloaded over it.
- `effective_remote` already makes an entry the server cannot read stand at its synced state, the mechanism this change reuses for the server side.
- An entry whose remote path breaks (a parent missing) and that equals its synced state is dropped from the effective remote. That reads as deleted there.

## Goals / Non-Goals

**Goals:**
- One rule for every skip reason: an item that was synced is held at its synced state on both sides.
- An unlistable subfolder no longer stops the cycle.

**Non-Goals:**
- Changing busy files.
- Syncing anything that is skipped today.
- Changing the mass-deletion thresholds.
- Clearing a held item's server copy automatically after some time.

## Decisions

### D1. The scan gives the planner its skipped items, with what identifies them

`Skipped` gains the item's path components when they are valid names (`Option<Vec<String>>`, `None` for a name that is not valid Unicode). It also gains the item's fingerprint (inode, size, modification time) where `symlink_metadata` succeeded.

- The invalid-name check moves after `symlink_metadata`, so a name that fails the naming rules still records its fingerprint.
- A subfolder that `read_dir` cannot list becomes `Skipped { reason: Unreadable(..) }`, with its path and fingerprint. Its folder item is *not* pushed to `items`, since nothing below it is known.
- The sync folder's own `read_dir` failure stays an error (sync-safety, *Missing folders are never synced*).

*Alternative:* match skipped items by their report text. Rejected: the text is lossy for invalid Unicode, and carries no inode.

### D2. Holding is decided by the planner, from the synced tree

`plan::held(skipped, synced) -> HashSet<EntryId>`, a pure function:

1. Hold each synced entry whose synced path equals a skipped item's path, compared in normalized form as `match_local` does.
2. Also hold a synced entry that a skipped *name* was, renamed to a name that fails the rules: the same inode, and for a file the same size and modification time, the evidence `match_local` takes for an unchanged file moved. Only if no scanned item claimed that entry. A symbolic link or special file is never matched this way: renaming never turns a file into a link, and a link can reuse the inode of a file just deleted (seen in CI, run 816). A link put in place of a synced file is caught by its path instead.
3. Close the set downwards: hold every synced entry below a held folder.

Entries the scan found, but whose contents `read_content` could not read, join the held set too. `scan_and_read` reports them separately from busy files. Today both arrive as `content: None` and look the same.

An unchanged synced file is never read, so its being unreadable shows only when the plan would act on it. So after planning, `run` tries to open each synced file the plan would replace (`Download`) or delete (`Delete`). Any it may not open joins the held set, and the cycle plans again. Each pass holds at least one more entry and acts on none it holds, so this ends. Moves and stashes need no read, and are not tried.

*Alternative:* open every file in the scan. Rejected: one more call per file on every scan, 242,000 for the owner's folder, to report files nothing would touch.

*Alternative:* keep the skipped entries out of the plan and patch the result afterwards. Rejected: the merge would still plan moves and deletions of their parents around them.

### D3. A held entry stands at its synced state on both sides, and records nothing

In `plan`, before merging:

- **Local:** a held entry's local view is its synced node and fingerprint. Any local view `match_local` gave it is replaced, as `busy` does for content.
- **Server:** a held entry's remote node is its synced node and revision, as `effective_remote` does for `remote.unreadable`. This holds against edits, moves and deletions from other computers.
- **Ancestors:** if the server deleted an ancestor of a held entry, the ancestor also stands at its synced state on the server side, so the held entry keeps a path. That covers the *folder deleted elsewhere* scenario. An ancestor the server only moved keeps its move, and the held entry moves with it on disk.
- **Records:** `held` joins `busy` in `Progress::record`'s early return, so the synced row stays exactly as it was. That's what makes the scenarios *readable again* and *edited while held* reduce to the ordinary three-way merge on the next run.

With both sides equal to the base, the merge plans no step for a held entry. So none reaches the deletion count, the confirmation, or the commit.

*Alternative:* mark held entries as "deleted here, ignore" in the merge. Rejected: every arm of the merge would need to know about it. Standing at the base needs no new arm.

### D4. The report line says the server keeps it

`Skipped::not_synced` for a held item appends `; the server keeps its last synced version` to the reason. Held and unheld items of the same kind then group as two lines in `skipped::summarize`, which tells the user which ones still exist elsewhere. The daemon's log and `klenba status` read the same lines. No new field reaches the state file.

## Risks / Trade-offs

- **An item held forever.** A file replaced for good by a link keeps its old version on the server, and other computers keep it. → Intended: the report says so on every run, and deleting it on another computer, or here once the link is gone, clears it.
- **An ancestor stood at synced, left behind by a deletion elsewhere.** The folder is shown as still there to this computer's plan until the held item clears. → Stays within this computer: its row is unchanged and nothing is committed.
- **Tests run as root in CI.** Root reads `0400` files and lists `0000` folders, so permission-based tests cannot fail there. → They detect it (the file turns out readable) and return early, saying so. Symbolic links, FIFOs and forbidden names cover the same planner paths, and they run everywhere.
- **A skipped name mistaken for a renamed entry.** A new file with a forbidden name would need a deleted synced file's inode, size and modification time to the nanosecond. → It would only hold the entry, which a later run releases. No data is lost either way.

## Migration Plan

Client-only. No state, protocol or format change. A client before this change keeps its current behaviour, and an updated one applies the new rule from its first cycle. Rollback is installing the earlier client.
