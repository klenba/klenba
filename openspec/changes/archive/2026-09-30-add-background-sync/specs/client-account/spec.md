# Spec Delta

## MODIFIED Requirements

### Requirement: Status
`klenba status` SHALL show the username, server, this device's name and ID, and the storage used against the quota (or "unlimited"). It SHALL also show whether the background daemon is running and, if it is, its state (idle, syncing, paused, offline or stopped), since when, the time of the last successful sync, the reason when it is paused, offline or stopped, and the items the last cycle skipped. When no account is configured it SHALL say so and suggest `klenba signup` or `klenba login`.

#### Scenario: Signed in
- **WHEN** a signed-in user runs `klenba status`
- **THEN** it shows their username, server, device and usage

#### Scenario: Daemon paused
- **WHEN** the daemon is paused on a mass deletion and the user runs `klenba status`
- **THEN** it shows that the daemon is paused, since when, and that `klenba sync --allow-deletes` will let it continue

#### Scenario: No daemon
- **WHEN** no daemon is running and the user runs `klenba status`
- **THEN** it says background sync is not running and suggests `klenba start`

### Requirement: Logout
`klenba logout` SHALL stop and remove the background service if it is installed, revoke this device on the server, then delete its stored secrets, its configuration and its sync state, but never the synced files themselves. If the server cannot be reached it SHALL refuse, unless `--force` is given, in which case it SHALL delete the local secrets, configuration and sync state and warn that the device stays valid on the server until revoked from another device.

#### Scenario: Signing out
- **WHEN** a signed-in user runs `klenba logout`
- **THEN** the device's token no longer works on the server, and no secret or configuration for the account remains on the computer

#### Scenario: Server unreachable
- **WHEN** the server cannot be reached
- **THEN** `klenba logout` fails and changes nothing, and `klenba logout --force` removes the local data with a warning naming `klenba devices revoke`

#### Scenario: Files stay, sync state goes
- **WHEN** a user who has synced files runs `klenba logout`
- **THEN** the files in the folder are untouched, and the sync state database and the folder's `.klenba` directory are removed

#### Scenario: Background sync stops
- **WHEN** a user whose daemon runs through `klenba start` runs `klenba logout`
- **THEN** no daemon runs afterwards and the background service is removed
