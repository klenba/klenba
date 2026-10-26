## ADDED Requirements

### Requirement: An invite carries its user's quota
An invite SHALL be creatable with a quota, and the account that signs up with it SHALL be created with that quota. An invite without one SHALL create an account without a quota, as before.

#### Scenario: An invite with a quota
- **WHEN** an invite for `ana` is created with a quota of 100 GB and `ana` signs up with it
- **THEN** `ana`'s quota is 100 GB from the moment the account exists

#### Scenario: An invite without a quota
- **WHEN** an invite is created with no quota
- **THEN** the account it creates has no quota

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

### Requirement: Scoped admin credentials
A server with admin routes SHALL accept, besides the admin token, a provisioning token and a deletion token, each set as its own secret. The provisioning token SHALL allow creating invites, setting quotas and listing users with their usage and quota, and nothing else. The deletion token SHALL allow disabling and deleting users, and nothing else. The admin token SHALL keep allowing every admin route. A scoped token on a route outside its scope SHALL be refused as the admin routes refuse a wrong token. A token that is not set SHALL allow nothing.

#### Scenario: Provisioning
- **WHEN** the provisioning token creates an invite and sets a quota
- **THEN** both succeed

#### Scenario: Provisioning cannot delete
- **WHEN** the provisioning token disables or deletes a user
- **THEN** the request is refused and the user is unchanged

#### Scenario: Deleting cannot provision
- **WHEN** the deletion token creates an invite or sets a quota
- **THEN** the request is refused and nothing changes

#### Scenario: An unset token
- **WHEN** no deletion token is set and a request presents an empty or made-up token for a deletion route
- **THEN** the request is refused
