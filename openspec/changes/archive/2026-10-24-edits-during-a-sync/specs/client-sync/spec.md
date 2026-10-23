## ADDED Requirements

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
