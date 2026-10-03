## MODIFIED Requirements

### Requirement: Logs
The daemon SHALL log one line for each cycle that changed something, each conflicted copy made, each reason items were newly skipped for an error (with how many and an example when there are several), and each change of state, and nothing for cycles with nothing to do. An item skipped in the cycle before SHALL NOT be logged again. On Linux the lines SHALL go to the service's journal; on macOS to a file under `~/Library/Logs/klenba/`, kept below a few megabytes.

#### Scenario: Quiet when idle
- **WHEN** the daemon runs for an hour with no changes on either side
- **THEN** it logs nothing in that hour

#### Scenario: Many links found at once
- **WHEN** the first cycle finds 3572 symbolic links in the folder
- **THEN** the daemon logs one line for them, and none for them in later cycles
