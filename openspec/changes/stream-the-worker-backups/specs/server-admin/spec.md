# Spec Delta

## MODIFIED Requirements

### Requirement: Backups on Cloudflare
A server on Cloudflare with a backup key SHALL back up everything it holds to its chunk bucket, under `backups/`, one object per backup named after the UTC time it was taken:
- users, invites and devices, with secrets only as the hashes it keeps;
- which user owns and mounts each namespace;
- each namespace's entries, revisions, sequence value, and the records of the chunks its revisions use, with the usage they add up to;
- the server secret.

The records of chunks that no committed revision uses, left by uploads never committed, SHALL not be in the backup.

Its backups SHALL end in an extension of their own, different from the home server's. The accounts SHALL be copied as they were at one moment, then each namespace they name as it was at one moment. A namespace added after the accounts were copied SHALL not be in the backup. Changes committed to a namespace while it is being copied SHALL not be in the backup.

A backup SHALL succeed whatever the number of entries, revisions and chunks the server holds, within the limits of the bucket. No single step SHALL hold a whole namespace at once. While a backup is taken, every namespace SHALL keep answering its devices' requests.

The server SHALL check every hour, and take a backup whenever there is none of its own or the newest is more than a day old. Each backup SHALL be encrypted and authenticated with the backup key, bound to its own name and time. Without the key it SHALL reveal nothing but its size. A backup that was altered, renamed to pass as another, cut short, or had any part of it removed, repeated or moved SHALL be refused.

After a backup is stored, all but the 7 newest of the server's own backups SHALL be removed. Other objects under `backups/`, the home server's backups among them, SHALL be left alone. A failed backup SHALL store nothing and remove nothing, and SHALL be tried again at the next hourly check. Each backup the hourly check takes SHALL be logged with its name and size, and each failure with its reason.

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

#### Scenario: A namespace too big to copy at once
- **WHEN** a namespace holds more revisions than one step copies, and a backup larger than one part of the bucket's uploads is taken
- **THEN** the backup is stored, and a restore of it into an empty server reports the same sequence value, usage and counts as the namespace had

#### Scenario: Committed during the backup
- **WHEN** a device commits a change to a namespace while the namespace is being copied
- **THEN** the commit succeeds, and the backup holds the namespace as it was when its copy began, without that change

#### Scenario: Leftover uploads
- **WHEN** a namespace holds a chunk that was uploaded but never committed, and a backup is taken
- **THEN** the backup holds no record of that chunk

#### Scenario: A piece removed
- **WHEN** a part of a backup is removed, repeated, moved, or cut off at the end, and the backup is checked or restored
- **THEN** it is refused as altered, and the server is unchanged

### Requirement: Restoring on Cloudflare
`klenba admin restore-backup` SHALL list the server's own backups, newest first, with when each was taken and its size. Every restore command SHALL go to the signed-in account's server, or to the server named with `--server`, and SHALL need the admin token, as the other admin commands do.

`klenba admin restore-backup <name> --check` SHALL open that backup on the server with its backup key, and check that the whole backup is there and unaltered. It SHALL say when the backup was taken and what it holds, and change nothing.

`klenba admin restore-backup <name>` SHALL restore that backup only into a server whose accounts and every namespace in the backup are empty, and refuse otherwise, changing nothing. A namespace part way through a restore that stopped SHALL count as empty. A namespace that, once its pages are loaded, does not hold exactly what the backup does SHALL be left unfinished, and the restore refused, saying so. A backup that cannot be opened with the server's backup key, or was altered or renamed, SHALL be refused, changing nothing. Backups in the format before this change SHALL still be restored.

A restore SHALL succeed whatever the size of the backup, within the limits of the bucket. If it stops part way, running it again SHALL finish it, and the result SHALL be the same as that of a restore that never stopped. The accounts SHALL be restored last, so that until a restore finishes, no device can use the server.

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

#### Scenario: Stopped part way
- **WHEN** a restore stops after some namespaces' pages are loaded but before it finishes, and is run again
- **THEN** it finishes, and the server reports the same sequence values, usage and counts as the backup

#### Scenario: Nobody signs in to a half-restored server
- **WHEN** a restore has stopped part way
- **THEN** no device token from the backup is accepted, until the restore is run again and finishes

#### Scenario: An older backup
- **WHEN** a backup taken before this change is restored into an empty server
- **THEN** it is restored as before
