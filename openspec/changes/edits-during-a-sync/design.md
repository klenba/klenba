# Design

## Context

How a run records a file today:
- `scan` takes each file's *fingerprint* (size, modification time, inode, `scan::fingerprint`). For a file it reads, it takes the fingerprint before and after the read, and keeps the file only if the two agree. So the scan's fingerprint stands for the bytes it read. The plan keeps it in `Plan::local`, under the ID each local version ends up with.
- `match_local` treats a file whose fingerprint equals its row's as unchanged, and does not read it (*Unchanged files are not read*).
- `apply` writes a row after each step (`Applier::record`). The row's fingerprint comes from `stat`, taken *at that moment*. `plan::agreed()` then keeps that fingerprint whenever the disk's content, as planned, equals the content the row records.
- `upload_content` reads a file again only for chunks the server is missing. A file with no chunks (empty), or whose chunks are all there already, is not read again at all. `upload_file`'s check, that the size and chunks are unchanged, covers only files that are read.
- A download writes a temporary file, sets its mode and modification time (`transfer::download`), records the inode it will have (`about_to_place`), and renames it into place. A rename keeps the inode, size and modification time.

So the fingerprint in a row can be newer than the content in it. Any edit between the scan and the `stat` disappears: the bytes written at the end are the edit's, but the content recorded is what was read before.

## Goals / Non-Goals

**Goals:**
- A row's fingerprint is never newer than its content, for files.
- One rule, rather than a check at each step.

**Non-Goals:**
- **Folders.** A folder's fingerprint is used only to find it by inode; its modification time changes with its contents, and never decides whether anything is read. Folders keep the `stat` at record time.
- **Rows already wrong.** A file whose edit 0.1.5 already lost has a row that matches the disk. Nothing can tell it apart from a synced file, so this change cannot find it. Editing the file again syncs it.
- **Committing the latest bytes.** A run still commits what it read. An edit after the read goes up in the next run, as a version of its own.

## Decisions

### D1. Carry each file's fingerprint through the run, rather than looking at the disk again

`Progress` gets a fingerprint for each entry:
- at the start, the scan's, from `Plan::local`;
- for a create or download, the temporary file's, taken in `about_to_place` just before the rename (it already looks at that file for its inode), and set once that file is in place.

`Applier::record` passes `Progress`'s fingerprint for a file, and `stat` only for a folder. A move or a mode change keeps the file's fingerprint, since neither changes the size, modification time or inode. So the carried fingerprint stays what the disk would show, as long as nothing else touched the file.

If something did, the row holds the fingerprint of what the run read or wrote, the disk holds another, and the next run reads the file and finds the edit. That covers every scenario in the spec, whatever step the edit falls between.

`agreed()` keeps its logic; its comment changes to say the fingerprint is the one the content was read or written with.

Alternatives considered:
- **`stat` at record time, and compare with the scan's.** If they differ, record no fingerprint, so that the next run reads the file. It has the same effect, but each step must know which fingerprint to compare with, and a download still needs the temporary file's. D1 is the same comparison, made once by the next scan.
- **Read the file again before the commit.** More reading on every upload, and the gap only moves to between that read and the `stat`.
- **Check the size and chunks of every file before its commit**, not only the ones with missing chunks. This closes the gap before the commit, but not the ones after it, nor the one after a download.

### D2. A hook after each action, for tests

The gaps are between a step and its record, so a test must edit a file exactly there. `Applier` gets `after_action`, an optional callback that `tick()` runs after each action, beside `stop_after`. It is `None` outside tests.

`tick()` already runs after each disk step (before its record), after each commit (before its rows) and after each download's rename (before its record). Those are exactly the points the spec names.

Alternatives considered:
- **`stop_after`, then edit, then run again.** The second run scans again, and would see the edit by itself, so it would not show the gap.
- **Edit between `plan` and `apply`**, as `sync_run.rs`'s test of *A changed file is not sent as planned* does. That covers the gaps before any step (the scenarios *Written just after it was found*, *Edited after the scan, with nothing to do* and *Content the server already has*), and those tests use it. It cannot reach a point after a commit or a download.

## Risks / Trade-offs

- **[A file read twice.]** An edit that puts back the same bytes still changes the modification time, so the next run reads the file again. → One extra read, and nothing uploaded, since the chunks are the same.
- **[An extra version.]** The empty file in *Written just after it was found* is committed, then its text. → Its history shows an empty version first. That is what the folder held when it was read; losing the text is what this change prevents.
- **[A carried fingerprint that is wrong.]** If an action changed a file's size, modification time or inode in a way D1 does not expect, the row would not match the disk, and the next run would read the file once more. → That costs a read, never data, because a row that does not match only ever causes a read.

## Migration Plan

- Nothing to migrate: rows keep their form, and a 0.1.5 row stays valid.
- Rolling back to 0.1.5 brings back only this bug.
- The version goes to 0.1.6 in the same change, since `packaging/release-check.sh` requires the tag to match the workspace version.
