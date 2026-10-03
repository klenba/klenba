## ADDED Requirements

### Requirement: Version
Every klenba SHALL know the git commit it was built from: abbreviated, with `-dirty` appended when it was built from a tree with uncommitted changes to tracked files, or `unknown` when it was built without git. `klenba --version` SHALL print the package version and that commit, as `klenba 0.1.0 (8c57aad)`.

#### Scenario: Which klenba this is
- **WHEN** a klenba built from commit `8c57aad` with no uncommitted changes runs `klenba --version`
- **THEN** it prints `klenba 0.1.0 (8c57aad)` and exits successfully, without contacting a server

## MODIFIED Requirements

### Requirement: Status
`klenba status` SHALL show the username, server, this device's name and ID, and the storage used against the quota (or "unlimited"). It SHALL show the commit this klenba was built from and the commit the server reports, or `unknown` for the server when it can't be reached or reports none. It SHALL also show whether the background daemon is running and, if it is, its state (idle, syncing, paused, offline or stopped), since when, the time of the last successful sync, the reason when it is paused, offline or stopped, and the items the last cycle skipped. When the running daemon was built from a different commit from this klenba, or does not say which, `klenba status` SHALL say so and that `klenba start` restarts it on this klenba. When the server can't be reached, it SHALL still show everything this computer knows locally, say in place of the storage that the server can't be reached and why, and exit successfully. When no account is configured it SHALL say so and suggest `klenba signup` or `klenba login`.

#### Scenario: Signed in
- **WHEN** a signed-in user runs `klenba status`
- **THEN** it shows their username, server, device and usage

#### Scenario: Daemon paused
- **WHEN** the daemon is paused on a mass deletion and the user runs `klenba status`
- **THEN** it shows that the daemon is paused, since when, and that `klenba sync --allow-deletes` will let it continue

#### Scenario: No daemon
- **WHEN** no daemon is running and the user runs `klenba status`
- **THEN** it says background sync is not running and suggests `klenba start`

#### Scenario: Server unreachable
- **WHEN** the server is down and a signed-in user runs `klenba status`
- **THEN** it shows their username, server, this computer's name and ID and the background sync's state, says the server can't be reached and why instead of the storage, shows the server's version as `unknown`, and exits successfully

#### Scenario: Versions
- **WHEN** a klenba built from `8c57aad` runs `klenba status` against a server that reports `1a2b3c4`
- **THEN** it shows `8c57aad` as this klenba's version and `1a2b3c4` as the server's

#### Scenario: Server reports no version
- **WHEN** the server's health answer has no `version`, as from a Worker deployed before this change or from the home server
- **THEN** `klenba status` shows the server's version as `unknown`

#### Scenario: Background sync runs an older klenba
- **WHEN** klenba was rebuilt at a new commit while the background sync kept running the old one, and the user runs `klenba status`
- **THEN** it shows which commit the background sync runs, and that `klenba start` restarts it on this klenba
