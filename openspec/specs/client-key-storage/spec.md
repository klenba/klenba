# client-key-storage Specification

## Purpose
Defines where a signed-in device keeps the secrets it needs to act without asking for the password (its device token and the master key), so they are protected by the operating system's keychain, and are only ever put in a plain file when the user explicitly chooses that.

## Requirements

### Requirement: Device secrets
A signed-in device SHALL store, as one item, its device token and the master key together with the master key's ID and the user ID. These secrets SHALL NOT be written anywhere else, including the configuration file, logs and error messages.

#### Scenario: Unattended use
- **WHEN** a signed-in device runs `klenba status` after the computer restarts
- **THEN** it works without asking for the password

### Requirement: Keychain by default
By default the client SHALL keep device secrets in the operating system keychain: the macOS Keychain, or the Secret Service on Linux. It SHALL use one item per account, under the service name `klenba` and the account name `<username>@<server host>`.

#### Scenario: Stored in the keychain
- **WHEN** a user signs up on a computer with a keychain
- **THEN** the keychain holds a `klenba` item for the account, and no key file exists

### Requirement: No silent fallback
Before creating anything on the server or on disk, `signup`, `login` and `recover` SHALL check that the chosen key storage works. When no keychain is available and `--key-file` was not given, the command SHALL stop, explain that no system keyring was found, and suggest `--key-file`, without creating an account, a device or any file.

#### Scenario: Headless machine
- **WHEN** a user runs `klenba login` on a Linux machine with no keyring and no `--key-file`
- **THEN** the command stops with the explanation and nothing is created on the server or the computer

### Requirement: Key file fallback
With `--key-file`, the client SHALL warn that anyone able to read the file can decrypt the account's data, then keep device secrets in a file in the platform's data directory, created readable and writable only by the user and replaced atomically. The configuration SHALL record that the key file is in use, so later commands use it without the flag.

#### Scenario: Opt-in file
- **WHEN** a user logs in with `--key-file`
- **THEN** the warning is shown, the key file exists with owner-only permissions, and later commands work without the flag

### Requirement: Removal on logout
Logging out SHALL delete the account's keychain item or key file.

#### Scenario: Nothing left behind
- **WHEN** a user logs out
- **THEN** neither a keychain item nor a key file for the account remains

### Requirement: Master key storage bytes
`klenba-core` SHALL provide a way to export a master key's 32 bytes for a device's own key storage, and to rebuild the master key from those bytes, its key ID and its user ID. The exported bytes SHALL be erased from memory when dropped, and the master key SHALL still never appear in debug output.

#### Scenario: Round trip
- **WHEN** a master key is exported and rebuilt with its key ID and user ID
- **THEN** the rebuilt key unwraps the same namespace key as the original
