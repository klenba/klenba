# history-lookup Specification

## Purpose
How the client looks things up in the account's history for browsing: quickly on a large history, and always with the answers that replaying the whole history gives.

## ADDED Requirements

### Requirement: Same answers as replaying the history
A lookup of a folder's listing, a file's versions or a folder's changes through the history index SHALL return exactly what replaying every revision in order returns, including after renames and moves, a name reused by another file, names that differ only in case or Unicode form, deleted folders, and revisions that could not be read.

#### Scenario: Generated histories
- **WHEN** many histories with renames, moves, deletions, reused and case-different names and unreadable revisions are generated, and every path that was ever used in each is looked up both ways
- **THEN** every indexed answer equals the replayed answer

#### Scenario: A file that moved between folders
- **WHEN** a file was renamed, moved to another folder and later deleted
- **THEN** its versions and notes, including where each move went, are those of replaying the history

### Requirement: A lookup reads only what it concerns
A lookup SHALL examine only the revisions that can affect its answer: those of the entries that were at or below the path, and of the folders above them. It SHALL NOT replay the history of unrelated entries.

#### Scenario: A file in a large history
- **WHEN** a file with three versions is looked up in a history of 240,000 revisions
- **THEN** fewer than 100 revisions are examined

#### Scenario: Deleting many files in one folder
- **WHEN** 30,000 files in one folder were deleted
- **THEN** listing the folder takes time proportional to the files in it, not to their square

### Requirement: The index is built while loading
The index SHALL be built when the history is fetched, in the job that fetches it and not on the screen's thread, so the loading message shows while it builds and keys work as they do while loading.

#### Scenario: Opening
- **WHEN** a user opens `klenba tui` on a large history
- **THEN** the loading message shows until the history and its index are ready, and the screen does not freeze after that for the index
