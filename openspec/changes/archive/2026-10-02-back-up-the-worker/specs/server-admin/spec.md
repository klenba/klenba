# Spec Delta

## ADDED Requirements

### Requirement: Backups on Cloudflare
A server on Cloudflare with a backup key SHALL back up everything it holds to its chunk bucket, under `backups/`, one object per backup named after the UTC time it was taken:
- users, invites and devices, with secrets only as the hashes it keeps;
- which user owns and mounts each namespace;
- each namespace's entries, revisions, chunk records, sequence value and usage;
- the server secret.

Its backups SHALL end in an extension of their own, different from the home server's. The accounts SHALL be copied as they were at one moment, then each namespace they name as it was at one moment. A namespace added after the accounts were copied SHALL not be in the backup.

The server SHALL check every hour, and take a backup whenever there is none of its own or the newest is more than a day old. Each backup SHALL be encrypted and authenticated with the backup key, bound to its own name and time. Without the key it SHALL reveal nothing but its size. A backup that was altered, or renamed to pass as another, SHALL be refused.

After a backup is stored, all but the 7 newest of the server's own backups SHALL be removed. Other objects under `backups/`, the home server's backups among them, SHALL be left alone. A failed backup SHALL remove nothing, and SHALL be tried again at the next hourly check.

The backup key SHALL be one that `klenba-server admin backup-key` prints, set as a secret on the deployment. `klenba admin backup` SHALL take a backup at once and print its name. A server without a backup key SHALL take no backups, and `klenba admin backup` SHALL then fail, saying the key is not set.

#### Scenario: The first check
- **WHEN** a server on Cloudflare with a backup key and no backups of its own runs its hourly check
- **THEN** it stores one backup under `backups/`

#### Scenario: Once a day
- **WHEN** the newest backup is 23 hours old at an hourly check
- **THEN** no backup is taken, and the first check after it is more than a day old takes one

#### Scenario: Seven are kept, and the home server's are left alone
- **WHEN** an eighth backup is stored in a bucket that also holds the home server's backups
- **THEN** the oldest of the server's own is removed, 7 remain, and the home server's are all still there

#### Scenario: Without the key
- **WHEN** someone with only the bucket reads a backup object
- **THEN** it contains no readable usernames, file metadata, token hashes or server secret

#### Scenario: No key set
- **WHEN** the deployment has no backup key
- **THEN** its hourly checks store nothing, and `klenba admin backup` fails saying the backup key is not set

#### Scenario: On demand
- **WHEN** the owner runs `klenba admin backup`
- **THEN** a new backup is stored, and its name is printed

#### Scenario: The home server does not take them for its own
- **WHEN** `klenba-server admin restore-backup` lists the backups in a bucket that also holds the Worker's
- **THEN** only the home server's backups are listed

### Requirement: Restoring on Cloudflare
`klenba admin restore-backup` SHALL list the server's own backups, newest first, with when each was taken and its size. Every restore command SHALL go to the signed-in account's server, or to the server named with `--server`, and SHALL need the admin token, as the other admin commands do.

`klenba admin restore-backup <name> --check` SHALL open that backup on the server with its backup key, and check that it holds a complete export. It SHALL say when the backup was taken and what it holds, and change nothing.

`klenba admin restore-backup <name>` SHALL restore that backup only into a server whose accounts and every namespace in the backup are empty, and refuse otherwise, changing nothing. A backup that cannot be opened with the server's backup key, or was altered or renamed, SHALL be refused, changing nothing.

After a restore, the server SHALL answer every API request as it did when the backup was taken: the same devices are signed in, the same feeds and sequence values are returned, and every chunk committed before the backup is found in the bucket. The command SHALL then compare, for each namespace, the sequence value, usage and counts the server reports with those in the backup, and say whether they agree. Last, it SHALL say when the backup was taken, and that every computer that synced since then must sign out and in again.

#### Scenario: A fresh deployment
- **WHEN** a Worker is deleted, deployed again with the same bucket, admin token and backup key, and its newest backup is restored
- **THEN** a device signed in before the backup still works, its changes feed is as it was at the backup, and every file committed before the backup downloads byte for byte

#### Scenario: Checking first
- **WHEN** the owner runs `restore-backup <name> --check`
- **THEN** it says when the backup was taken and what it holds, and the server is unchanged

#### Scenario: Not over existing data
- **WHEN** a backup is restored into a server that already has a user
- **THEN** it is refused, and the server is unchanged

#### Scenario: The wrong key
- **WHEN** a backup is restored, or checked, on a server whose backup key is not the one it was sealed with
- **THEN** it is refused, saying the backup cannot be read with this key, and the server is unchanged

#### Scenario: Computers are told to start afresh
- **WHEN** a backup is restored
- **THEN** the command prints when the backup was taken, and says every computer that synced since then must sign out and in again
