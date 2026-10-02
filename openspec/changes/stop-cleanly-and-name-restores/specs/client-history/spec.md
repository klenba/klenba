# Spec Delta

## MODIFIED Requirements

### Requirement: A restore asks first
Before changing anything, a restore SHALL show what it will do, as counts of files brought back, put back to an earlier version and left alone, and paths it cannot restore, then ask for confirmation. It SHALL also name the files and folders it brings back, and the files it puts back to an earlier version: up to 10 of each kind, and then how many more there are. `--yes` SHALL go ahead without asking. Without a terminal and without `--yes`, it SHALL change nothing and exit with an error saying `--yes` is needed. When there is nothing to restore it SHALL say so and change nothing.

#### Scenario: Declined
- **WHEN** a user answers anything other than yes
- **THEN** nothing changes on the server or in the folder

#### Scenario: A script
- **WHEN** `klenba restore` runs without a terminal and without `--yes`
- **THEN** it changes nothing and exits non-zero, saying `--yes` is needed

#### Scenario: Already as it was
- **WHEN** a user restores a file to the version it already has
- **THEN** the command says there is nothing to restore

#### Scenario: What comes back is named
- **WHEN** a user restores a folder as it was before 14 of its files were deleted and one was changed
- **THEN** before asking, the plan names the changed file as put back, names 10 of the deleted files as brought back, and says 4 more are brought back
