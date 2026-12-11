# Design

## Context

`apply.rs` carries out the planner's disk steps with "the checks only the moment of doing can make". `Create` checks that nothing is at the target path, and `Unstash` that the folder directly above it is a folder. Neither looks further up, so the kernel follows a link anywhere in the parent path. The planner cannot see this: a local link is skipped by the scan and has no entry, so the remote `Projects` and its children are planned as creations.

## Goals / Non-Goals

**Goals:**
- `Create` and `Unstash` never write through a link (spec: *Nothing is placed through a symbolic link*).

**Non-Goals:**
- Changing the planner so the children are not planned at all. The report would be shorter, but the check at the moment of doing is needed anyway.
- `Stash`, `Delete`, `Download` and `SetExec`, which act on a path the scan found and fingerprinted. The scan does not descend into links.
- Closing the window between the check and the rename (a link swapped in during that instant), which needs `openat`-style calls throughout.

## Decisions

- **One helper in `apply.rs`**, walking the relative path's parents from the sync folder down with `symlink_metadata`, each of which must be a directory. `Create` and `Unstash` call it before anything is recorded; `Unstash`'s existing one-level check is replaced by it. The alternative, canonicalizing the parent and comparing it with the root, would also refuse a link that points back inside the folder to a path the scan does not know by that name, but says less plainly what is wanted.
- **Skip, do not fail.** The step is reported as not synced, as the neighbouring checks are, and the next run plans it again. Nothing is recorded, so the entry has no place in the synced tree to be missed from.

## Risks / Trade-offs

- [One `lstat` per parent per created item] → small beside a download; no cache until it is measured to matter.
- [The report lists every item below the link, each run] → reports already group skipped items by reason (`client-sync`).
