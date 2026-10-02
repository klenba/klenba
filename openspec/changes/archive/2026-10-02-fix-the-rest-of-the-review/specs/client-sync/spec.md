## MODIFIED Requirements

### Requirement: Unreadable server entries are never applied
An entry from the server whose metadata cannot be decrypted, whose plaintext kind differs from its decrypted kind, whose name could not exist on every platform, or which sits at the root of the folder under the name of the folder's own `.klenba` directory in any case or Unicode form, SHALL be skipped with a warning and SHALL NOT change the folder.

#### Scenario: Tampered entry
- **WHEN** the server returns an entry whose encrypted metadata does not decrypt
- **THEN** the run warns about it, applies the other changes, and leaves the folder's copy of that entry untouched

#### Scenario: An entry named as the work directory
- **WHEN** the server returns a folder named `.KLENBA` at the root
- **THEN** the run warns about it as unreadable, and nothing is written into the folder's `.klenba` directory

## ADDED Requirements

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
