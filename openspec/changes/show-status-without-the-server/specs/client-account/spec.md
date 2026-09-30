# Spec Delta

## MODIFIED Requirements

### Requirement: Status
`klenba status` SHALL show the username, server, this device's name and ID, and the storage used against the quota (or "unlimited"). It SHALL also show whether the background daemon is running and, if it is, its state (idle, syncing, paused, offline or stopped), since when, the time of the last successful sync, the reason when it is paused, offline or stopped, and the items the last cycle skipped. When the server can't be reached, it SHALL still show everything this computer knows locally, say in place of the storage that the server can't be reached and why, and exit successfully. When no account is configured it SHALL say so and suggest `klenba signup` or `klenba login`.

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
- **THEN** it shows their username, server, this computer's name and ID and the background sync's state, says the server can't be reached and why instead of the storage, and exits successfully
