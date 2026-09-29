# Proposal

## Why

The server can create accounts, sign devices in and recover passwords, but nothing on a user's computer can do those things yet. The only way to use it is the test suite. The client is the largest remaining piece, so it is split in two. This change delivers the part everything else depends on: getting a device into an account, and keeping that device's keys safe. With it, a person can take an invite from the admin, create an account, save their recovery key, and sign in their other computers. `add-client-sync` then builds the sync engine on top of working, tested authentication and key storage.

## What Changes

- **The `klenba` command** gains account commands:
  - `signup <server> <invite-code>`, `login <server> <username>` and `recover <server> <username>`, which bring a device into an account;
  - `logout`, which revokes the device on the server and then removes its keys;
  - `password`, which changes the password;
  - `recovery-key`, which replaces the recovery key;
  - `devices`, which lists devices and revokes one;
  - `status`, which shows the account, server, usage and quota.
- **Signup and the recovery key.** Signup asks for the password twice, shows the 24-word recovery key once as a numbered grid, and asks for three randomly chosen words back before finishing. The words are never stored, so they cannot be shown again; `klenba recovery-key` replaces them.
- **Password strength floor.** Every new password (signup, change, recovery) is estimated for how guessable it is. Weak ones are refused with a reason and a suggestion to use a passphrase. The server stores material that allows offline guessing, so the password is the main thing protecting it.
- **Device keys.** The device token and the master key are kept in the operating system keychain: macOS Keychain, or the Secret Service on Linux (GNOME Keyring, KWallet). Where no keychain exists, as on a headless Linux machine, the client refuses to fall back silently. The user can opt in with `--key-file` to a file readable only by them, after a clear warning.
- **Configuration.** One account per computer user, stored in the platform's standard config location: server URL, username and device ID. Server URLs must be HTTPS, except `localhost`.
- **Non-interactive use.** When standard input is not a terminal, every prompt (passwords, recovery words) reads the next line from it, so scripts and tests can drive every command.
- **Server: fetching the bundle for recovery.** A device recovering an account has neither the password nor the key bundle, and today the server hands out the bundle only after a password login. A new endpoint returns the bundle to a client that proves the recovery key, with the same verification and throttling as `POST /v1/recover`.
- **Core: storing the master key on a device.** `klenba-core` gains a narrow way to export the master key's bytes for the device's key storage, and to rebuild the key from them.

## Capabilities

### New Capabilities
- `client-account`: the account commands, their prompts and output, the signup and recovery-key flow, configuration, and the HTTPS-only rule.
- `client-key-storage`: where a device keeps its token and master key, the keychain and the opt-in key-file fallback, and removing them on logout.
- `password-policy`: how password strength is judged, the floor new passwords must meet, and how a refusal is explained.

### Modified Capabilities
- `accounts`: adds a requirement for fetching the key bundle with the recovery auth key, which recovery on a new device needs.

## Impact

- `klenba-client` gains a CLI and new dependencies: argument parsing, a keychain library, a password strength estimator, hidden password input, and platform directories. All are reviewed through `cargo deny`.
- `klenba-client`'s `api` module refuses non-HTTPS server URLs other than `localhost`.
- The client's integration tests start a real `klenba-server` in-process, so `klenba-server` becomes a development dependency of `klenba-client`.
- `klenba-server` gains one endpoint (`POST /v1/recover/bundle`) and `docs/protocol.md` documents it. The format is unchanged. `klenba-core` gains a master-key export and import for device storage.
- The server's test harness moves into `klenba-server` behind a test-support feature, so the client's tests can start a server.
- There is no sync yet: `klenba` cannot sync files until `add-client-sync`.
