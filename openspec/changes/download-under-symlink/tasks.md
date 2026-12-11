# Tasks

## 1. The failing test

- [x] 1.1 Add the issue's sequence to `crates/klenba-client/tests/sync_run.rs`: B has a link `Projects` pointing outside its folder, A creates `Projects/a.txt` and `Projects/deep/b.txt` and syncs, B syncs twice, A syncs. It asserts that nothing was written where the link points, B's report skips the files, B deleted nothing on the server, and A still has both. Then B removes the link, syncs, and has both files. Verify that it fails before the fix, and record how.

  Done 2026-12-11: it failed at the first assertion, with `Projects` skipped ("something new is there") and `Projects/a.txt` not skipped, having gone through the link.

## 2. The check

- [x] 2.1 In `crates/klenba-client/src/sync/apply.rs`, add a helper that says whether every parent of a relative path is a real directory by `symlink_metadata`, and skip `DiskStep::Create` and `DiskStep::Unstash` with a reported reason when it is not, before anything is recorded. Replace `Unstash`'s one-level check with it. Verify that the 1.1 test passes, and `cargo test -p klenba-client`.

## 3. Integration

- [x] 3.1 Run CI's checks locally (`CLAUDE.md`), and verify each passes.
- [ ] 3.2 Archive the change with `/opsx:archive`, and verify `openspec/specs/sync-safety/spec.md` has the new requirement.
