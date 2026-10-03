## MODIFIED Requirements

### Requirement: The report
The run SHALL finish with a summary of how many entries were uploaded, downloaded, deleted, moved, copied as conflicts and skipped, followed by one line per conflict and one line per reason items were skipped for. A reason with one item SHALL name the item and the reason; a reason with several SHALL give the reason, how many items, and one of them as an example. With `--skipped`, the run SHALL list every skipped item on its own line with its reason instead. It SHALL exit with a non-zero status if any item was skipped because of an error; ignored files SHALL NOT count as errors.

#### Scenario: Skipped for an error
- **WHEN** a run skips a file whose name is not valid on every platform
- **THEN** the report names the file and the rule, and the command exits non-zero

#### Scenario: Many skipped for one reason
- **WHEN** a run skips 3572 symbolic links
- **THEN** the report has one line for them, with the reason, the count 3572 and one link's path

#### Scenario: Every skipped item
- **WHEN** the same run is made with `--skipped`
- **THEN** the report lists each of the 3572 links on its own line
