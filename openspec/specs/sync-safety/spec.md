# sync-safety Specification

## Purpose
Keeps a sync from faithfully copying an accident to every device: a folder that is missing or unmounted is never read as "everything was deleted", and a run that would delete many entries in either direction stops for confirmation first.

## Requirements

### Requirement: Missing folders are never synced
When the sync folder does not exist or cannot be read, `klenba sync` SHALL refuse to run and SHALL change nothing locally or on the server. There SHALL be no option to override this.

#### Scenario: Folder removed
- **WHEN** the synced folder has been deleted or renamed and `klenba sync` runs
- **THEN** the command fails, saying the folder is missing, and nothing on the server changes

### Requirement: Unmounted folders are never synced
When the folder is empty but the last sync recorded entries in it, and the folder's underlying device or inode differs from the last sync, `klenba sync` SHALL treat it as missing and refuse.

#### Scenario: External drive not mounted
- **WHEN** the folder lives on an external drive that is not mounted, leaving an empty directory at its path
- **THEN** the command refuses, and nothing on the server is deleted

### Requirement: Mass deletions need confirmation
When a run's planned deletions, counting both local deletions sent to the server and server deletions applied locally, number more than 25, or at least 5 and more than 20% of the entries last synced, the run SHALL stop before applying any action. At a terminal it SHALL list up to 20 of the deletions and ask `[y/N]`, applying the run only on `y`. When standard input is not a terminal it SHALL apply the run only if `--allow-deletes` was given.

#### Scenario: Folder emptied by mistake
- **WHEN** 200 of 300 synced files are deleted locally and `klenba sync` runs in a script without `--allow-deletes`
- **THEN** the run stops, says how many entries would be deleted and how to allow it, and nothing is deleted or uploaded

#### Scenario: Declined at the terminal
- **WHEN** the user answers anything but `y` to the confirmation
- **THEN** the run applies nothing and exits non-zero

#### Scenario: Deletions from another device
- **WHEN** another device deleted 40 synced files and this computer syncs without `--allow-deletes` in a script
- **THEN** this computer's copies are not deleted and the run stops

#### Scenario: Small deletions proceed
- **WHEN** 2 of 5 synced files are deleted locally
- **THEN** the run deletes them on the server without asking

### Requirement: Skipped items are never deleted
A skipped item (sync-folder, *What is skipped*) at the path of an entry last synced, and every entry last synced below a skipped folder, SHALL be held as last synced for as long as it is skipped:
- it SHALL NOT be deleted, moved or changed on the server by this computer;
- the server's changes to it, and its deletion by another computer, SHALL NOT be applied to it on this computer;
- once it is no longer skipped, the next run SHALL merge it as if it had been unchanged here since the last sync.

A synced item renamed to a name that fails the naming rules SHALL be held the same way at its old name, recognized as an unchanged rename is (the same inode, and for a file the same size and modification time), and SHALL NOT sync as a deletion. A held item SHALL count toward no deletion, so it never triggers the mass-deletion confirmation. The report SHALL say, for each held item, that the server keeps its last synced version. Busy files are not held. They keep *Busy files wait*.

#### Scenario: A synced file replaced by a symbolic link
- **WHEN** a synced file `notes.txt` is replaced by a symbolic link and the computer syncs
- **THEN** the server still has `notes.txt` as last synced, another computer still has it after its next sync, and the report says it is skipped and kept on the server

#### Scenario: A synced folder replaced by a symbolic link
- **WHEN** a synced folder `Projects/` with 3 files is moved elsewhere and replaced by a symbolic link to its new place, and the computer syncs
- **THEN** nothing is deleted on the server, and the run does not ask to confirm deletions

#### Scenario: A synced file renamed to a forbidden name
- **WHEN** a synced file `notes.txt` is renamed to `notes:v2.txt` on Linux and the computer syncs
- **THEN** the server still has `notes.txt` as last synced, and the report names `notes:v2.txt` and the forbidden character

#### Scenario: A held file changed on another computer
- **WHEN** a synced file this computer cannot read is edited on another computer, and this computer syncs
- **THEN** this computer's file is left as it is, and the server keeps the other computer's edit

#### Scenario: A held file readable again
- **WHEN** a held file becomes readable again, unchanged here, after another computer edited it
- **THEN** the next sync downloads the other computer's edit, with no conflicted copy

#### Scenario: A held file edited while held
- **WHEN** a held file becomes readable again after being edited here, and another computer also edited it
- **THEN** the next sync keeps both versions, as for any file edited on both computers

#### Scenario: A folder deleted elsewhere around a held file
- **WHEN** another computer deletes a synced folder `docs/` that holds a file this computer cannot read, and this computer syncs
- **THEN** `docs/` and the file stay on this computer, and once the file can be read again the next sync applies the deletion, as for any deletion of an unchanged file

#### Scenario: Below a folder that cannot be listed
- **WHEN** a synced folder `private/` with 2 files becomes unlistable and the computer syncs
- **THEN** the server keeps `private/` and both files as last synced, and the rest of the folder syncs

### Requirement: Nothing is placed through a symbolic link
The sync SHALL place a file or folder in the sync folder, whether newly downloaded or moved there, only when every folder above its path, up to the sync folder, is a real folder on this computer. When one of them is a symbolic link, or anything else that is not a folder, the item SHALL NOT be written, SHALL be reported as skipped, and SHALL NOT be recorded as synced, so that it is never read as deleted on this computer. Once the path is real folders again, a later run SHALL place it.

#### Scenario: A file from another computer below a local link
- **WHEN** this computer's folder has a symbolic link `Projects` pointing outside it, another computer creates a real `Projects/a.txt` and syncs, and this computer syncs twice
- **THEN** nothing is written where the link points, the report says `Projects/a.txt` is skipped, the server still has `Projects/a.txt`, and the other computer still has it after its next sync

#### Scenario: A folder below a local link
- **WHEN** this computer's folder has a symbolic link `Projects` pointing outside it, and another computer creates `Projects/deep/a.txt` and syncs, and this computer syncs
- **THEN** neither `deep` nor `a.txt` is created where the link points

#### Scenario: The link is removed
- **WHEN** the link `Projects` is then removed and this computer syncs
- **THEN** `Projects/a.txt` is downloaded into the sync folder
