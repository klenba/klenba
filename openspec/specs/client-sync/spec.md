# client-sync Specification

## Purpose
Defines what one `klenba sync` run does: it brings a signed-in computer's folder and the server into agreement, deciding every change by comparing each entry's local, last-synced and server states. Conflicts never lose data, and an interrupted run is completed by the next one.

## Requirements

### Requirement: A sync run
`klenba sync` SHALL, on a signed-in computer and without asking for the password, unlock the account's keys from the key store, pull the server's changes since the last run, scan the folder, decide an action for every entry by comparing its local state, its last-synced state and its server state, check those actions against the deletion guard rails, apply them, and report what it did. When no account is configured it SHALL fail with the not-signed-in message.

#### Scenario: Two computers converge
- **WHEN** files are added on computer A and different files on computer B, and each then runs `klenba sync` twice in turn
- **THEN** both folders hold the same files, with the same names, contents, modification times and executable bits

#### Scenario: Nothing to do
- **WHEN** `klenba sync` runs twice in a row with no changes anywhere
- **THEN** the second run uploads, downloads and changes nothing, and reports that everything is up to date

### Requirement: Local changes reach the server
A file or folder created, edited, deleted, renamed or moved in the folder since the last sync SHALL be created, updated, deleted or moved on the server accordingly, keeping the same entry for edits, renames and moves.

#### Scenario: Rename keeps history
- **WHEN** a synced file is renamed locally and `klenba sync` runs
- **THEN** the server records a move of the same entry, not a delete and a create

#### Scenario: New folder with contents
- **WHEN** a folder containing files is created locally and synced
- **THEN** the folder and its files exist on the server, the folder created before its contents

### Requirement: Server changes reach the folder
An entry created, updated, deleted or moved on the server since the last sync SHALL be created, updated, deleted or moved in the folder accordingly.

#### Scenario: Edited elsewhere
- **WHEN** another computer edits a synced file and this computer runs `klenba sync`
- **THEN** the file here has the new content and modification time

### Requirement: Unreadable server entries are never applied
An entry from the server whose metadata cannot be decrypted, whose plaintext kind differs from its decrypted kind, whose name could not exist on every platform, or which sits at the root of the folder under the name of the folder's own `.klenba` directory in any case or Unicode form, SHALL be skipped with a warning and SHALL NOT change the folder.

#### Scenario: Tampered entry
- **WHEN** the server returns an entry whose encrypted metadata does not decrypt
- **THEN** the run warns about it, applies the other changes, and leaves the folder's copy of that entry untouched

#### Scenario: An entry named as the work directory
- **WHEN** the server returns a folder named `.KLENBA` at the root
- **THEN** the run warns about it as unreadable, and nothing is written into the folder's `.klenba` directory

### Requirement: Unchanged files are not read
A file whose size, modification time and inode match the last-synced state SHALL be treated as unchanged without reading its contents.

#### Scenario: Large folder, no changes
- **WHEN** nothing changed since the last sync
- **THEN** the run reads no file contents and makes no uploads

### Requirement: Conflicts never lose data
When both sides changed an entry since the last sync:
- both edited: the version already on the server SHALL stay exactly as the server has it, name and folder, and the local version SHALL be kept as a conflicted copy where it is on this computer (beside the original, unless it was moved here);
- edited on one side and deleted on the other: the edit SHALL win, and the entry SHALL be restored where it was deleted;
- moved or renamed differently on both sides: the server's move SHALL win, and any local content edit SHALL be kept.

#### Scenario: Both edited
- **WHEN** computers A and B both edit `report.pdf`, A syncs, then B syncs
- **THEN** both end up with `report.pdf` holding A's version and a conflicted copy holding B's

#### Scenario: Edited here, deleted there
- **WHEN** A deletes a file that B has edited, A syncs, then B syncs
- **THEN** the file exists again on both, with B's content

#### Scenario: Deleted here, edited there
- **WHEN** B deletes a file locally that A has edited and synced, and B then syncs
- **THEN** B downloads A's version instead of deleting it on the server

### Requirement: Conflicted copy names
A conflicted copy SHALL be named `<stem> (conflicted copy, <device name> <YYYY-MM-DD>)<extension>`, after the local version's name and in its folder, with ` 2`, ` 3` and so on appended before the extension if that name is taken. It SHALL sync like any other new file.

#### Scenario: Copy name
- **WHEN** the device named `desktop` makes a conflicted copy of `report.pdf` on 2026-09-29
- **THEN** the copy is `report (conflicted copy, desktop 2026-09-29).pdf`

### Requirement: First sync merges identical content
When an item exists locally and on the server at the same path with no last-synced state (a first sync, or after a crash), it SHALL be adopted as synced if its contents produce the same chunk IDs, and otherwise the local item SHALL become a conflicted copy.

#### Scenario: Second computer with the same files
- **WHEN** a computer whose folder already holds copies of the account's files syncs for the first time
- **THEN** nothing is uploaded or downloaded for the identical files, and no conflicted copies are made for them

### Requirement: Interrupted runs are completed
A run SHALL record each action as synced only after it has completed, so that if a run stops at any point, the next run completes the remaining work without losing or duplicating any file.

#### Scenario: Killed mid-upload
- **WHEN** `klenba sync` is killed while uploading, and run again
- **THEN** the second run finishes the upload, and the server holds exactly one entry for each file

#### Scenario: Killed after a commit
- **WHEN** a run is killed after the server accepted a commit but before recording it, and sync runs again
- **THEN** the second run recognizes its own change and makes no duplicate or conflicted copy

### Requirement: The report
The run SHALL finish with a summary of how many entries were uploaded, downloaded, deleted, moved, copied as conflicts and skipped, followed by one line per conflict and one line per reason items were skipped for. A reason with one item SHALL name the item and the reason; a reason with several SHALL give the reason, how many items, and one of them as an example. With `--skipped`, the run SHALL list every skipped item on its own line with its reason instead. It SHALL exit with a non-zero status if any item was skipped because of an error; ignored files SHALL NOT count as errors.

#### Scenario: Skipped for an error
- **WHEN** a run skips a file whose name is not valid on every platform
- **THEN** the report names the file and the rule, and the command exits non-zero

#### Scenario: Many skipped for one reason
- **WHEN** a run skips 3572 symbolic links
- **THEN** the report has one line for them, with the reason, the count 3572 and one link's path

#### Scenario: Every skipped item
- **WHEN** the same run is made with `--skipped`
- **THEN** the report lists each of the 3572 links on its own line

### Requirement: One sync at a time
A sync run SHALL never apply changes while another run for the same account on the same computer is applying. `klenba sync` SHALL wait for a background cycle in progress to finish, saying that it is waiting if the wait is noticeable, and then run as usual.

#### Scenario: Manual sync during a background cycle
- **WHEN** the daemon is in the middle of a cycle and the user runs `klenba sync`
- **THEN** the command waits for the cycle to finish, then runs, and neither run duplicates or loses anything

#### Scenario: Confirming deletions for a paused daemon
- **WHEN** the daemon is paused on a mass deletion and the user runs `klenba sync --allow-deletes`
- **THEN** the command performs the deletions, and the daemon's next cycle finds nothing left to confirm

### Requirement: Transfers run several at a time
A sync run SHALL upload and download chunks several at a time, across files and within a file, with at most 8 chunks in memory or in flight at once, and SHALL fetch the content of at most 8 files ahead of the file it is placing. Running transfers together SHALL NOT change the order in which a run changes the folder or the server, what it reports, or how an interrupted run is completed: a file SHALL enter the folder only whole, decrypted and checked, and an error in any transfer SHALL fail the run as it would have one transfer at a time.

#### Scenario: Many small files
- **WHEN** another computer added 200 files of one chunk each and this computer syncs
- **THEN** all 200 arrive intact, fetched several at a time rather than one after another

#### Scenario: One large file
- **WHEN** another computer added a file of many chunks and this computer syncs
- **THEN** the file arrives byte for byte, its chunks fetched several at a time

#### Scenario: Interrupted mid-transfer
- **WHEN** a run is interrupted while several files are being fetched
- **THEN** no partial file is in the folder, and the next run completes the sync

#### Scenario: A chunk fails its check
- **WHEN** one of several chunks being fetched fails its check
- **THEN** the run fails with the same error a one-at-a-time run would give, and files placed before it stay placed

### Requirement: Progress at a terminal
When a person runs `klenba sync` at a terminal, it SHALL show as it goes how many files it has read, how many pieces it has uploaded and how many files it has downloaded, on one line it rewrites, and leave the final counts shown. With no terminal, as in the daemon or a script, it SHALL show nothing of this.

#### Scenario: A long first sync
- **WHEN** a person syncs a folder of many large files at a terminal
- **THEN** a line counting the files read and the data uploaded updates while the sync runs

### Requirement: A changed file is not sent as planned
A file that changes between being read and being uploaded SHALL NOT be committed with the content that was read; it SHALL be reported as changed and synced on the next run.

#### Scenario: Edited during a sync
- **WHEN** a file is rewritten with other bytes of the same length after the sync read it but before its upload
- **THEN** that run reports it changed and commits nothing for it, and the next run uploads what it holds now

### Requirement: Edits during a sync are not lost
A sync run SHALL record each file as it was when the run read it, or as the run wrote it. It SHALL NOT record a file as the disk shows it at some later moment. The record is what *Unchanged files are not read* compares with.

So a file edited at any point in a run, from the scan to the end, SHALL NOT be recorded as synced with its edit. The next run SHALL read it and upload what it holds then. This SHALL hold whether or not the run uploads anything for that file, including when the server already has its content.

#### Scenario: Written just after it was found
- **WHEN** a sync finds a new, empty file, and the file is written with text before the run ends
- **THEN** the run may commit the empty file, and the next run uploads the text

#### Scenario: Edited after the scan, with nothing to do
- **WHEN** a synced file is edited after a run's scan found it unchanged
- **THEN** the run records nothing new for it, and the next run uploads the edit

#### Scenario: Content the server already has
- **WHEN** a new file holds content the server already has, and it is edited after the scan but before its commit
- **THEN** the next run uploads the edit

#### Scenario: Edited after its upload
- **WHEN** a file is edited after its new content was committed, but before the run moved on
- **THEN** the next run uploads the edit

#### Scenario: Edited just after a download
- **WHEN** a person edits a file right after a sync downloads it into place
- **THEN** the next run uploads the edit, and it is not taken for the downloaded content
