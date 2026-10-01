# Spec Delta

## ADDED Requirements

### Requirement: Admin on Cloudflare
The server on Cloudflare SHALL offer the admin operations as HTTP routes under `/v1/admin/`: invite a user, list users, disable and enable a user, and set a quota, with the same rules and results as `klenba-server admin invite`, `users`, `disable`, `enable` and `quota`. Each route SHALL require the admin token, a secret set on the deployment, sent as `Authorization: Bearer <token>`. A missing or wrong token SHALL get 401. Without an admin token set, every admin route SHALL answer 404.

`klenba admin invite`, `users`, `disable`, `enable` and `quota` SHALL call these routes on the server of the account the computer is signed in to, or on a server named with `--server`. The first use SHALL ask for the admin token and keep it in the system keychain, beside the account's keys. A token the server refuses SHALL be forgotten, and asked for again next time.

#### Scenario: Invite through the client
- **WHEN** the owner runs `klenba admin invite bob` with the right admin token
- **THEN** an invite code is printed, and `GET /v1/invites/{code}` returns username `bob`

#### Scenario: Wrong token
- **WHEN** an admin route is called with a wrong token
- **THEN** it answers 401 and changes nothing

#### Scenario: No token set
- **WHEN** the deployment has no admin token
- **THEN** every admin route answers 404

### Requirement: Moving to Cloudflare
`klenba-server admin export <file>` SHALL write everything the server's database holds, and its server secret, to a file readable only by its owner:
- users, invites and devices, with secrets only as the hashes the database keeps;
- which user owns and mounts each namespace;
- each namespace's entries, revisions, chunk records, sequence value and usage.

`klenba admin import <file>` SHALL load such a file into a server on Cloudflare whose accounts and namespaces are all empty, and refuse otherwise, changing nothing. After an import, the server SHALL answer every API request as the exported server did: the same devices are signed in, the same feeds and sequence values are returned, and the same chunks are found where their records say. `import` SHALL then compare, for each namespace, the sequence value, usage and counts the server reports with those in the file, and say whether they agree.

#### Scenario: A device carries on
- **WHEN** a home server is exported, the file imported into an empty Worker, and a client signed in to the home server is pointed at the Worker
- **THEN** its device token still works, and its changes feed continues from its cursor with nothing missing or repeated

#### Scenario: Not over existing data
- **WHEN** an import is run against a Worker that already has a user
- **THEN** it is refused, and the Worker is unchanged
