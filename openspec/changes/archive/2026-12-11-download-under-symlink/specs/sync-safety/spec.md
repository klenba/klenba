# Spec Delta

## ADDED Requirements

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
