# Spec Delta

## MODIFIED Requirements

### Requirement: Configuration
The server SHALL read its settings from a TOML file: the listen address, the data directory, the list of trusted proxy addresses, the chunk store (`disk`, the default, or `s3`) and, for `s3`, the endpoint, bucket, region (default `auto`) and access key ID. An environment variable `KLENBA_<SETTING>` SHALL override the corresponding file setting. The S3 secret key SHALL come only from `KLENBA_S3_SECRET_ACCESS_KEY` or from a file named by the `s3_secret_access_key_file` setting; a config file that contains the secret key itself SHALL be refused. The backup key SHALL likewise come only from `KLENBA_BACKUP_KEY` or from a file named by the `backup_key_file` setting, and a config file that contains the backup key itself SHALL be refused. A backup key SHALL be 64 hexadecimal digits, surrounding whitespace ignored. With the `s3` store, a missing endpoint, bucket, access key ID or secret key, or an endpoint that is plain HTTP to anything but localhost, SHALL be an invalid setting. A backup key that is malformed or unreadable, or one given without the `s3` store, SHALL be an invalid setting. An invalid setting SHALL stop the server at startup with an error naming the setting.

#### Scenario: Environment override
- **WHEN** the file sets the listen address and `KLENBA_LISTEN` sets a different one
- **THEN** the server listens on the address from `KLENBA_LISTEN`

#### Scenario: Invalid setting
- **WHEN** the listen address is not a valid socket address
- **THEN** the server exits at startup with an error naming the listen address setting

#### Scenario: A bucket setting missing
- **WHEN** the chunk store is `s3` and no bucket is set
- **THEN** the server exits at startup with an error naming the bucket setting

#### Scenario: A secret in the config file
- **WHEN** the config file contains the S3 secret key
- **THEN** the server exits at startup with an error naming that setting and saying where the secret belongs

#### Scenario: A backup key in the config file
- **WHEN** the config file contains the backup key
- **THEN** the server exits at startup with an error naming that setting and saying where the key belongs

#### Scenario: A backup key without a bucket
- **WHEN** a backup key is set and the chunk store is `disk`
- **THEN** the server exits at startup with an error naming the backup key setting and saying backups need the `s3` store

#### Scenario: A malformed backup key
- **WHEN** the file named by `backup_key_file` does not hold 64 hexadecimal digits
- **THEN** the server exits at startup with an error naming `backup_key_file`

## ADDED Requirements

### Requirement: Backup key
`klenba-server admin backup-key` SHALL print a new random 256-bit backup key as 64 hexadecimal digits, alone on standard output, so that it can be redirected into a file, and SHALL say on standard error to keep a copy somewhere other than the server and the bucket. It SHALL need no configuration and change nothing.

#### Scenario: A new key
- **WHEN** the admin runs `admin backup-key` twice
- **THEN** each prints a different line of 64 hexadecimal digits, and a server given either as its backup key starts

### Requirement: Database backups
A server with a backup key SHALL back up its database and its server secret to its chunk bucket, under `backups/`, one object per backup named after the UTC time it was taken. While serving, it SHALL check every hour and take a backup whenever there is none or the newest is more than a day old, starting at startup, so that restarts never delay a backup. A backup SHALL be a consistent copy of the database taken while the server runs, and SHALL be checked as a sound database before it is stored. Each backup SHALL be encrypted and authenticated with the backup key, bound to its own name and time: without the key it SHALL reveal nothing but its size, and a backup that was altered, or renamed to pass as another, SHALL be refused on restore. After a backup is stored, all but the 7 newest backups SHALL be removed; a failed backup SHALL remove nothing, and SHALL be logged and tried again at the next hourly check. `klenba-server admin backup` SHALL take a backup at once, including while the server runs, and print its name. A server without a backup key SHALL take no backups.

#### Scenario: The first day
- **WHEN** a server with a backup key and no backups starts
- **THEN** it stores one backup under `backups/` without waiting a day

#### Scenario: A restart
- **WHEN** a server whose newest backup is 23 hours old restarts and serves for two more hours
- **THEN** it takes no backup at startup, and takes one new backup at the first hourly check after the newest is more than a day old

#### Scenario: Seven are kept
- **WHEN** an eighth backup is stored
- **THEN** the oldest is removed and the 7 newest remain

#### Scenario: The bucket is unreachable
- **WHEN** a backup is due and the bucket cannot be reached
- **THEN** the failure is logged, no existing backup is removed, and the next hourly check tries again

#### Scenario: Without the key
- **WHEN** someone with only the bucket reads a backup object
- **THEN** it contains no readable database content, usernames or file metadata

#### Scenario: On demand
- **WHEN** the admin runs `admin backup` while the server is running
- **THEN** a new backup is stored, its name printed, and the server keeps serving

### Requirement: Restoring a backup
`klenba-server admin restore-backup` SHALL list the backups in the bucket, newest first, with when each was taken and its size. `admin restore-backup <name>` SHALL restore that backup into the data directory, refusing while the server is running. Before changing anything it SHALL fetch the backup, check it with the backup key and check the database inside it; a backup that fails any check SHALL change nothing. It SHALL then move the current database, its journal files and the server secret aside under names that say when they were replaced, rather than delete them, and put the backup's database and secret in their place, the secret readable only by its owner. It SHALL work on a data directory that is empty or was never initialized, so that a server can be rebuilt on a new machine from its bucket and backup key alone. The restored server SHALL start on the same chunk bucket and serve every file committed before the backup. Having restored, the command SHALL say when the backup was taken and that every computer that synced since then must sign out and in again.

#### Scenario: A new machine
- **WHEN** the admin configures an empty data directory with the old server's bucket and backup key, runs `restore-backup` with the newest backup's name and starts the server
- **THEN** the server starts and every file committed before that backup downloads byte for byte

#### Scenario: Listing
- **WHEN** the admin runs `restore-backup` without a name
- **THEN** it lists every backup, newest first, and changes nothing

#### Scenario: The wrong key
- **WHEN** the admin restores a backup with a different backup key
- **THEN** the command fails saying the backup cannot be read with this key, and the data directory is unchanged

#### Scenario: The server is running
- **WHEN** the admin runs `restore-backup <name>` while `serve` is running on the same data directory
- **THEN** the command refuses, saying to stop the server first, and nothing changes

#### Scenario: Nothing is lost
- **WHEN** a backup is restored over a data directory that has a database and a secret
- **THEN** those files are still in the data directory under new names that say when they were replaced

#### Scenario: Computers are told to start afresh
- **WHEN** a backup is restored
- **THEN** the command prints when the backup was taken and says every computer that synced since then must sign out and in again
