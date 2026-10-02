# client-history Specification

## Purpose
Lets people see what was in their folder before and put it back: the earlier versions of a file, a file that was deleted, or a whole folder as it was at a point in time, without ever deleting or moving anything to do it.

## Requirements

### Requirement: Paths
`klenba history` and `klenba restore` SHALL take a path inside the signed-in account's synced folder, absolute or relative to the current directory, which need not exist on disk. A path outside the synced folder SHALL be refused. `klenba history` without a path SHALL mean the whole folder. Names SHALL be matched as the sync matches them, so a path that differs only in case or Unicode form from a name in the history refers to it.

#### Scenario: A deleted file's path
- **WHEN** a user runs `klenba history docs/report.pdf` in the synced folder after `report.pdf` was deleted
- **THEN** the command lists the deleted file's versions

#### Scenario: Outside the folder
- **WHEN** a user runs `klenba restore /etc/hosts`
- **THEN** the command fails, saying the path is not inside the synced folder

### Requirement: History of a file
`klenba history <file>` SHALL list the versions of whatever has been at that path, newest first: every revision that changed the file's content, size, modification time or executable bit, from every entry that was at that path over time. Each version SHALL show its number, counted from the oldest so it never changes, the local time it was saved to the minute, the name of the computer that saved it (or "a removed computer" with the start of its ID), and its size. The current version SHALL be marked, or the last one when the file is deleted. A rename or move SHALL NOT be a version, and SHALL be shown as a note.

#### Scenario: An edited file
- **WHEN** a file was created on one computer and edited twice on another
- **THEN** its history lists versions 3, 2 and 1 with each computer's name, and marks version 3 current

#### Scenario: A deleted file
- **WHEN** a file with two versions was deleted
- **THEN** its history lists both versions and marks version 2 as the last before the deletion

#### Scenario: A reused name
- **WHEN** a file was deleted and a new file was later saved at the same path
- **THEN** the path's history lists the versions of both, in order, with numbers continuing across them

#### Scenario: Renamed
- **WHEN** a file was renamed without changing its content
- **THEN** no new version appears, and the listing notes the rename

#### Scenario: Never there
- **WHEN** nothing has ever been at the path
- **THEN** the command fails, saying so

### Requirement: History of a folder
`klenba history <folder>` SHALL list the changes to everything that was inside the folder at the time of each change, newest first, grouped by computer and by minute. Each line SHALL show the local time, the computer, and how many files were added, changed, deleted, and moved in or out.

#### Scenario: A mass deletion
- **WHEN** 212 files in a folder were deleted by one sync
- **THEN** the folder's history shows one line with the time, the computer and "deleted 212 files"

### Requirement: Points in time
`klenba restore --at <time>` SHALL use the state of the account made of every revision saved strictly before that time, so a time copied from `klenba history` means just before the changes shown at that minute. Times SHALL be read in the computer's local time zone, as `YYYY-MM-DD HH:MM`, `YYYY-MM-DD HH:MM:SS` or `YYYY-MM-DD` (midnight). A local time that occurs twice when the clocks go back SHALL mean the earlier one; a local time skipped when they go forward, or a time in another form, SHALL be refused with the accepted forms.

#### Scenario: Just before a deletion
- **WHEN** a folder's history shows files deleted at 13:34 and the user restores the folder `--at "2026-09-30 13:34"`
- **THEN** the files deleted at 13:34 are part of what is restored

#### Scenario: A time that does not exist
- **WHEN** the user gives a local time skipped by the start of daylight saving time
- **THEN** the command fails, explaining that the time does not exist in the local time zone

### Requirement: What a restore puts back
`klenba restore <path>` SHALL make the path as it was at the chosen point:
- a file, to the version given with `--version N` or to its state at `--at <time>`;
- a path where nothing is now, to the last version that was there, when neither `--version` nor `--at` is given;
- a folder, with everything that was inside it, to its state at `--at <time>`.
Where a file is now, the old content SHALL be put back in place, and the version it replaces SHALL stay in the history. Where nothing is now, the old file or folder SHALL be brought back, with any missing parent folders. A restored file SHALL have the size, modification time and executable bit it had then, and the name it had then; if it was then called something other than the path's name (not just in another case or Unicode form), it SHALL keep the name at the path. `--version` SHALL be refused for a folder, and a restore of a folder without `--at` SHALL be refused.

#### Scenario: An earlier version
- **WHEN** a user restores `report.pdf --version 2` while version 4 is current
- **THEN** the file has version 2's content, and its history shows version 5 with that content after version 4

#### Scenario: A deleted file
- **WHEN** a user restores a deleted `docs/report.pdf` whose folder `docs` was deleted too
- **THEN** `docs` and `report.pdf` are brought back with the file's last version

#### Scenario: Renamed since
- **WHEN** a user restores `final.pdf --version 1` and version 1 was saved as `draft.pdf`
- **THEN** `final.pdf` has version 1's content and keeps the name `final.pdf`

#### Scenario: A folder after a confirmed mass deletion
- **WHEN** 212 files were deleted with `klenba sync --allow-deletes` and the user restores their folder `--at` a time before that
- **THEN** all 212 files are back, with the content they had then

### Requirement: A restore never deletes or moves
A restore SHALL NOT delete, move or rename anything. Paths that exist now but did not exist at the chosen point SHALL be left alone. A file moved away from a path since then SHALL be brought back at its old path as a copy, and the moved file SHALL stay where it is. Where the path now holds a folder and the restore would put a file there, or the reverse, the path SHALL be left alone and reported.

#### Scenario: Newer files stay
- **WHEN** a folder is restored to a time before 12 new files were added to it
- **THEN** the 12 files are still there afterwards

#### Scenario: A moved file
- **WHEN** a file was moved out of the folder after the chosen time and the folder is restored
- **THEN** a copy is at its old path and the moved file is unchanged

#### Scenario: A folder where a file was
- **WHEN** a path held a file at the chosen time and holds a folder now
- **THEN** the folder is left as it is and the restore reports the path

### Requirement: A restore asks first
Before changing anything, a restore SHALL show what it will do, as counts of files brought back, put back to an earlier version and left alone, and paths it cannot restore, then ask for confirmation. It SHALL also name the files and folders it brings back, and the files it puts back to an earlier version: up to 10 of each kind, and then how many more there are. `--yes` SHALL go ahead without asking. Without a terminal and without `--yes`, it SHALL change nothing and exit with an error saying `--yes` is needed. When there is nothing to restore it SHALL say so and change nothing.

#### Scenario: Declined
- **WHEN** a user answers anything other than yes
- **THEN** nothing changes on the server or in the folder

#### Scenario: A script
- **WHEN** `klenba restore` runs without a terminal and without `--yes`
- **THEN** it changes nothing and exits non-zero, saying `--yes` is needed

#### Scenario: Already as it was
- **WHEN** a user restores a file to the version it already has
- **THEN** the command says there is nothing to restore

#### Scenario: What comes back is named
- **WHEN** a user restores a folder as it was before 14 of its files were deleted and one was changed
- **THEN** before asking, the plan names the changed file as put back, names 10 of the deleted files as brought back, and says 4 more are brought back

### Requirement: A restore is a sync
A restore SHALL take its turn with other sync runs on the computer, as a sync does. It SHALL first sync, so that local changes not yet on the server are saved as versions before anything is restored, and SHALL stop without changing anything if that sync pauses. It SHALL then commit the restore and sync again, so the folder shows the result when the command ends. Restored content SHALL NOT be uploaded again. Other computers SHALL receive a restore as they receive any other change, and a restore SHALL appear in the history like any other change, so it can itself be undone by a restore.

#### Scenario: An unsynced edit
- **WHEN** a file was edited locally and not yet synced, and the user restores an earlier version of it
- **THEN** the local edit is saved as a version first, and can itself be restored afterwards

#### Scenario: Another computer
- **WHEN** a file is restored on one computer
- **THEN** the other computers get the restored content with their next sync, or within seconds when their background sync is running

#### Scenario: The background sync is busy
- **WHEN** the background sync is in the middle of a cycle when a restore starts
- **THEN** the restore waits for the cycle to finish, then runs

#### Scenario: Undoing a restore
- **WHEN** a folder was restored by mistake
- **THEN** restoring it again `--at` a time just before the restore puts back what the restore replaced

### Requirement: An interrupted restore
Running a restore again after it was interrupted SHALL complete it, without duplicating anything already restored.

#### Scenario: Interrupted midway
- **WHEN** a folder restore is interrupted after some of its commits succeeded and is then run again with the same arguments
- **THEN** every file is restored once, and the second run reports only what the first did not finish

### Requirement: Unreadable history
A revision whose metadata cannot be decrypted SHALL be shown as unreadable in listings and SHALL never be restored; a restore that would need it SHALL report the path and leave it alone.

#### Scenario: Unreadable version
- **WHEN** a version of a file cannot be decrypted
- **THEN** `klenba history` lists it as unreadable, and restoring that version is refused

### Requirement: An older server
When the server does not offer the revision feed, `klenba history` and `klenba restore` SHALL fail, saying the server needs updating, and SHALL change nothing.

#### Scenario: Server not updated
- **WHEN** a client runs `klenba history` against a server without the revision feed
- **THEN** the command says the server needs updating to use history
