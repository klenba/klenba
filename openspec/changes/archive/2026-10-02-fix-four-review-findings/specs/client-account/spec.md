# Spec Delta

## MODIFIED Requirements

### Requirement: Logout
`klenba logout` SHALL stop and remove the background service if it is installed, revoke this device on the server, then delete its stored secrets, its configuration and its sync state, but never the synced files themselves. Before deleting the sync state, it SHALL put back, as the next sync would, anything an interrupted sync had moved aside to `.klenba`. If something cannot go back in place, it SHALL refuse, changing nothing and naming where the item is, even with `--force`. Deleting the sync state SHALL never delete an item moved aside. If the server cannot be reached it SHALL refuse, unless `--force` is given, in which case it SHALL delete the local secrets, configuration and sync state and warn that the device stays valid on the server until revoked from another device.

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

#### Scenario: A sync stopped while moving a file
- **WHEN** a sync stops after moving a file aside to `.klenba` but before putting it at its new place, and the user then runs `klenba logout` or `klenba logout --force`
- **THEN** the file is back in the folder, and only then is `.klenba` removed

#### Scenario: A parked file cannot go back
- **WHEN** a file moved aside cannot go back, because its place is now taken
- **THEN** `klenba logout` fails, naming where the file is, and removes nothing
