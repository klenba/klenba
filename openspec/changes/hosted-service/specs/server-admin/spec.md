## ADDED Requirements

### Requirement: User deletion
An operator SHALL be able to delete a user, on the home server with `klenba-server admin delete <username>` and on a server with admin routes with `klenba admin delete <username>`. Deleting SHALL remove the user, their devices and their invites, and the entries, revisions and chunks of the namespaces they own, including the chunk bytes in the store. The command SHALL refuse a user who is not disabled, so that a mistaken name cannot remove a working account. After a deletion the username SHALL be free to invite again. Backups taken before the deletion are not changed, and the documentation SHALL say so.

#### Scenario: Delete a disabled user
- **WHEN** the operator disables `bob` and then deletes him
- **THEN** `bob` is not listed, his namespace and its chunk bytes are gone, and `bob` can be invited again

#### Scenario: Delete a working account
- **WHEN** the operator deletes a user who is not disabled
- **THEN** the command fails, saying to disable the user first, and nothing is removed

#### Scenario: Delete an unknown user
- **WHEN** the operator deletes a username that has no account
- **THEN** the command fails and nothing changes

#### Scenario: Both servers
- **WHEN** the same deletion runs on the home server and on the Worker
- **THEN** both leave no row or chunk of the user's namespaces behind
