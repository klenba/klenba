# Spec Delta

## MODIFIED Requirements

### Requirement: Logout
`klenba logout` SHALL revoke this device on the server, then delete its stored secrets, its configuration and its sync state, but never the synced files themselves. If the server cannot be reached it SHALL refuse, unless `--force` is given, in which case it SHALL delete the local secrets, configuration and sync state and warn that the device stays valid on the server until revoked from another device.

#### Scenario: Signing out
- **WHEN** a signed-in user runs `klenba logout`
- **THEN** the device's token no longer works on the server, and no secret or configuration for the account remains on the computer

#### Scenario: Server unreachable
- **WHEN** the server cannot be reached
- **THEN** `klenba logout` fails and changes nothing, and `klenba logout --force` removes the local data with a warning naming `klenba devices revoke`

#### Scenario: Files stay, sync state goes
- **WHEN** a user who has synced files runs `klenba logout`
- **THEN** the files in the folder are untouched, and the sync state database and the folder's `.klenba` directory are removed
