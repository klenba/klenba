## ADDED Requirements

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
