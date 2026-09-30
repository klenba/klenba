# Spec Delta

## ADDED Requirements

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
