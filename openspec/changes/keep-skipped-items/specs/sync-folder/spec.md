## MODIFIED Requirements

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
