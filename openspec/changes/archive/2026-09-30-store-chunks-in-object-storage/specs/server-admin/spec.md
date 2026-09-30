# Spec Delta

## MODIFIED Requirements

### Requirement: Configuration
The server SHALL read its settings from a TOML file: the listen address, the data directory, the list of trusted proxy addresses, the chunk store (`disk`, the default, or `s3`) and, for `s3`, the endpoint, bucket, region (default `auto`) and access key ID. An environment variable `KLENBA_<SETTING>` SHALL override the corresponding file setting. The S3 secret key SHALL come only from `KLENBA_S3_SECRET_ACCESS_KEY` or from a file named by the `s3_secret_access_key_file` setting; a config file that contains the secret key itself SHALL be refused. With the `s3` store, a missing endpoint, bucket, access key ID or secret key, or an endpoint that is plain HTTP to anything but localhost, SHALL be an invalid setting. An invalid setting SHALL stop the server at startup with an error naming the setting.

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

## ADDED Requirements

### Requirement: Chunk store in use
The server SHALL record which store its chunks are in, and SHALL refuse to start when the configured store is a different one, saying where the chunks are and how to move them. A server with no chunks SHALL start on whichever store is configured, and record it. Upgrading a server from before this requirement SHALL record the data directory.

#### Scenario: Configured for a bucket, chunks on disk
- **WHEN** a server whose chunks are in its data directory is started with the `s3` store
- **THEN** it exits with an error naming `klenba-server admin move-chunks`, and nothing changes

#### Scenario: A new server on a bucket
- **WHEN** a server with no chunks yet is started with the `s3` store
- **THEN** it starts, records the bucket, and keeps new chunks there

### Requirement: Moving chunks to a bucket
`klenba-server admin move-chunks` SHALL copy every chunk in the data directory to the configured bucket, check each copy, and then switch the server to the bucket in one step. It SHALL refuse while the server is running. An interrupted move SHALL leave the server using its data directory, as before the move, and running the command again SHALL complete it without leaving extra copies in the bucket. The chunk files in the data directory SHALL be left in place for the operator to remove.

#### Scenario: A move
- **WHEN** an operator stops the server, configures the bucket, runs `move-chunks` and starts the server
- **THEN** every chunk downloads from the bucket, byte for byte, and the chunk files are still in the data directory

#### Scenario: An interrupted move
- **WHEN** `move-chunks` is interrupted after copying some chunks
- **THEN** the server still starts on its data directory, and a second run completes the move

#### Scenario: The server is running
- **WHEN** an operator runs `move-chunks` while `serve` is running on the same data directory
- **THEN** the command refuses, saying to stop the server first, and nothing changes
