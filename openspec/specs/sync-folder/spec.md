# sync-folder Specification

## Purpose
Defines the synced folder on disk: where it is, what in it is synced, ignored or skipped, how renames are recognized, how downloads are written so a half-written file is never visible, and how names behave on platforms that decompose Unicode or ignore case.

## Requirements

### Requirement: Folder location
The synced folder SHALL be `~/Klenba` unless `klenba folder <path>` chose another before the first sync, and SHALL be created on the first sync if it does not exist. `klenba folder` with no argument SHALL show the folder. Changing the folder after the first sync SHALL be refused.

#### Scenario: Default folder
- **WHEN** a newly signed-in user runs `klenba sync` without choosing a folder
- **THEN** `~/Klenba` is created and synced

#### Scenario: Too late to move
- **WHEN** a user who has already synced runs `klenba folder ~/Elsewhere`
- **THEN** the command fails and the folder stays where it is

### Requirement: What is synced
Regular files and folders, including empty folders, SHALL be synced with their name, contents, modification time and executable bit. The following SHALL be ignored silently: `.DS_Store`, names starting with `._`, names ending in `.swp`, names starting with `~$`, `Thumbs.db`, `desktop.ini`, and the `.klenba` directory at the folder root.

#### Scenario: Junk is not uploaded
- **WHEN** macOS creates `.DS_Store` files in the folder
- **THEN** they are never uploaded and are not reported

#### Scenario: Empty folder
- **WHEN** an empty folder is created locally and synced
- **THEN** it exists on every other computer after their next sync

### Requirement: What is skipped
Items whose names fail the entry-naming validation rules, symbolic links, sockets, devices and FIFOs SHALL NOT be synced, and SHALL be reported as skipped with the reason. So SHALL an item the sync cannot inspect, a file whose contents cannot be read when the sync needs to read, replace or delete it, and a folder below the sync folder that cannot be listed. An unchanged file is not opened only to check it can be read. A folder that cannot be listed SHALL NOT stop the rest of the folder from syncing. What happens to a skipped item that was synced before is set by *Skipped items are never deleted* in `sync-safety`.

#### Scenario: Colon in a name on Linux
- **WHEN** a file named `notes:v2.txt` is created on Linux
- **THEN** it is not uploaded, and the report names it and the forbidden character

#### Scenario: Symbolic link
- **WHEN** the folder contains a symbolic link
- **THEN** it is neither followed nor uploaded, and the report says it was skipped

#### Scenario: File that cannot be read
- **WHEN** the folder contains a file owned by another user with mode `0400`
- **THEN** it is not uploaded, and the report names it and says it cannot be read

#### Scenario: Folder that cannot be listed
- **WHEN** a subfolder `private/` cannot be listed, and `notes.txt` beside it is new
- **THEN** the report says `private` cannot be read, and `notes.txt` is uploaded in the same run

### Requirement: Busy files wait
A file whose size or modification time changes while it is being read SHALL be left out of the run and reported as busy, and SHALL be synced by a later run once it is stable.

#### Scenario: File still downloading
- **WHEN** a browser is still writing a large download into the folder during a sync
- **THEN** that file is not uploaded in this run, and is uploaded in full by a later one

### Requirement: Renames are recognized
A file or folder that appears at a new path with the same inode and kind as a synced entry whose old path is gone SHALL be treated as a rename or move of that entry.

#### Scenario: Moved into a subfolder
- **WHEN** a synced file is moved into another folder locally
- **THEN** the server records a move, and no chunks are uploaded again

### Requirement: Atomic downloads
Downloaded files SHALL be written to a temporary file inside `.klenba` at the folder root, verified chunk by chunk, and renamed into place only when complete, then given their synced modification time and executable bit. A partially downloaded file SHALL never be visible at its real path.

#### Scenario: Interrupted download
- **WHEN** a sync is killed in the middle of downloading a file
- **THEN** the file's real path holds either the previous version or nothing, never a partial file

### Requirement: Names across platforms
Local names SHALL be matched to synced entries by their normalized form (Unicode NFC, then case-folded), so a decomposed name on disk matches its entry. On a case-insensitive filesystem, a download whose normalized name matches a different local item SHALL become a conflicted copy instead of overwriting it, and a rename that only changes case SHALL be applied.

#### Scenario: Decomposed name on macOS
- **WHEN** macOS reports the synced file `café.txt` in decomposed form
- **THEN** sync treats it as the same entry and uploads nothing

#### Scenario: Case-only rename
- **WHEN** another device renames `notes.txt` to `Notes.txt` and a Mac syncs
- **THEN** the Mac's file is renamed to `Notes.txt`
