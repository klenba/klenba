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
