# Tasks

## 1. Dependencies and test harness

- [x] 1.1 Add the client's dependencies (argument parsing, the `keyring` crate with the macOS Keychain and Linux Secret Service backends, `zxcvbn`, hidden password input, platform directories, TOML) and review any newly required license before allowing it in `deny.toml`; verify `cargo build --workspace` and `cargo deny check` pass, installing any system library the keychain backend needs and noting it for CI
- [x] 1.2 Move the server's test harness into `klenba-server` as a `testing` module behind a `test-support` feature, switch the server's tests to it, and add `klenba-server` (with `test-support`) as a development dependency of `klenba-client`; verify the server's test suite passes unchanged

## 2. Core and server additions

- [x] 2.1 Add `MasterKey::to_storage_bytes` (zeroized on drop) and `MasterKey::from_storage_bytes(user_id, key_id, bytes)` to `klenba-core`; verify a test that an exported and rebuilt key unwraps the same namespace key and still prints redacted in debug output
- [x] 2.2 Add `POST /v1/recover/bundle` to the protocol crate (types and sample JSON), the server (same verifier, throttling and disabled-user handling as recover) and `docs/protocol.md`; verify HTTP tests for success, the identical 401 for a wrong key and an unknown user, throttling after 10 failures, and 403 for a disabled user, and that the protocol doc test still passes

## 3. Client foundations

- [x] 3.1 Make `api::Client::new` refuse URLs that are not HTTPS unless the host is `localhost`, `127.0.0.1` or `::1`, and update its callers; verify tests for an HTTPS URL, local HTTP, and refused remote HTTP
- [x] 3.2 Add the `config` module: platform paths with the `KLENBA_HOME` override, `config.toml` with the account's server, username, IDs and key storage kind (no secrets), atomic writes, and the one-account check; verify tests for paths, round trip, and refusing a second account
- [x] 3.3 Add the `KeyStore` trait and its `Memory`, `KeyFile` (owner-only permissions, atomic replace) and `Keychain` backends, storing the device token, master key bytes, master key ID and user ID as one item; verify tests for each backend (the keychain test runs only where a keychain is available and says it was skipped otherwise), file permissions, and that secrets never appear in debug output
- [x] 3.4 Add the `password` policy module (zxcvbn, floor score 3, username, server host and `klenba` as known words, explanation plus passphrase suggestion); verify tests for the password-policy spec examples, reporting and replacing any example the estimator scores differently than the spec expects
- [x] 3.5 Add the `Prompt` trait with a terminal implementation (hidden secrets; one line of stdin per prompt when stdin is not a terminal) and a scripted implementation for tests; verify tests for both input modes

## 4. Account flows

- [x] 4.1 Implement signup: URL and key-store checks first, invite lookup, password twice with the policy, key derivation, the numbered 24-word display with its warning, confirmation of three random words (lenient, naming a wrong position), then account creation, secrets and config, and the offer to clear the screen; verify tests for success, mismatched passwords, an abandoned signup leaving nothing on the server and the invite usable, an invalid invite failing before any password prompt, and a wrong word being named
- [x] 4.2 Implement login: prelogin, derivation, login, unlocking the bundle and checking the namespace key before storing anything, with no policy check; verify tests for a second computer, "wrong username or password", and the throttled message
- [x] 4.3 Implement recover: lenient word entry, `recover/bundle`, a new password with the policy, reset, sign-in, and the message about other devices; verify tests that the new password works, the old one fails, other devices stay signed in, and mistyped words fail before contacting the server
- [x] 4.4 Implement logout: revoke, then delete secrets and config; refuse when the server is unreachable; `--force` with its warning; verify tests for a normal logout leaving nothing behind and for both unreachable-server cases
- [x] 4.5 Implement `password` and `recovery-key`, sending the bundle revision and confirming new words exactly as signup does; verify tests that the old password or recovery key stops working and that a wrong current password changes nothing
- [x] 4.6 Implement `devices` (current device marked), `devices revoke <prefix>` (at least 6 hex digits, exactly one match) and `status` (including the not-signed-in message); verify tests for revoking by prefix and refusing short or ambiguous prefixes
- [x] 4.7 Wire key-store selection into signup, login and recover: no silent fallback when no keychain is available, the `--key-file` warning, and the choice recorded in the config; verify tests that a missing keychain stops the command before anything is created and that `--key-file` is remembered by later commands

## 5. The `klenba` binary

- [x] 5.1 Build the `klenba` binary: the commands and flags, the real terminal prompt and key-store backends, and one-line errors with a non-zero exit code; verify `klenba --help` lists every command and a failing command prints one line and exits non-zero
- [x] 5.2 Add binary tests that run `klenba` with `KLENBA_HOME` in a temporary directory, `--key-file` and stdin input against a real server: signup, status, login from a second home, devices, password, recovery-key, recover, devices revoke and logout; verify they pass under `cargo test --workspace`

## 6. Documentation and CI

- [x] 6.1 Write `docs/client.md` for users: signing up, keeping the recovery key, signing in other computers, recovering, devices, where keys are kept and when to use `--key-file`, and choosing a strong password; verify with a test that every command the guide shows exists in `klenba --help`
- [x] 6.2 Update CI with any system library the keychain backend needs to build; verify a pushed commit shows a green run on the forge
