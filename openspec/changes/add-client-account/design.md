# Design

## Context

See proposal.md for motivation. The server implements the `accounts` spec over HTTP, and `klenba-client` already has an `api` module that speaks the whole protocol. It is used today only by the server's tests. `klenba-core` provides `create_account`, `PasswordKeys`, `KeyBundle` (unlock, change password, reset with recovery key, regenerate recovery key) and `RecoveryKey` (24 words, lenient parsing). The `klenba` binary is still a placeholder.

Constraints from earlier decisions:

- Keys live in the OS keychain. On headless Linux the plain-file fallback is used only when the user explicitly opts in.
- New passwords must meet a strength floor (zxcvbn score 3).
- One account per computer user in v1.
- Linux and macOS.

## Goals / Non-Goals

**Goals:**
- A person can go from an invite code to a signed-in device, with a recovery key they have demonstrably written down, in one calm command.
- A device's secrets never touch disk unprotected unless the user explicitly chose the key file.
- Every flow is testable without a terminal or a desktop keyring, against a real server.

**Non-Goals:**
- Syncing files, the folder to sync, the daemon, and the macOS CI runner (`add-client-sync`).
- Several accounts per computer user.
- A graphical interface.
- Changing the format.

## Decisions

### D1. Crate layout: flows in a library, the terminal at the edge

```
  klenba-client (lib)
    api         protocol client (exists) + HTTPS-only rule
    config      where things live; the account config file
    keystore    trait KeyStore + Keychain / KeyFile / Memory backends
    password    strength policy
    account     signup, login, recover, logout, password, recovery-key,
                devices, status: all logic, talking to the user only through
                trait Prompt
  klenba (bin)  clap parsing + the terminal Prompt; nothing else
```

Every flow is a library function taking a `Prompt`, a `KeyStore` and a config location. Tests drive them with a scripted `Prompt` and an in-memory `KeyStore`. The binary only parses arguments, picks the real backends and prints errors. Alternative considered: logic in `main.rs`, tested only by running the binary. That makes every test depend on terminal emulation and on a keyring being present.

### D2. Where things live

```
  Linux                                   macOS
  $XDG_CONFIG_HOME/klenba/config.toml     ~/Library/Application Support/klenba/config.toml
  (default ~/.config/klenba)
  $XDG_DATA_HOME/klenba/key (opt-in)      ~/Library/Application Support/klenba/key (opt-in)
  (default ~/.local/share/klenba)
```

`KLENBA_HOME` overrides both roots; tests use it. `config.toml` holds the server URL, username, user ID, namespace ID, device ID and which key storage is in use. It holds no secrets. It is written atomically (temp file, then rename). `add-client-sync` will add the folder path and its state database next to it.

If a config exists, `signup`, `login` and `recover` refuse ("already signed in as bob on https://files.example.org; run `klenba logout` first"). That is the one-account rule.

### D3. Device secrets and the key store

What a device keeps secret: the **device token** and the **master key**, together with the master key's ID and the user ID, which are needed to rebuild it. They are stored as one small item. The master key is stored rather than the namespace key so the same item still works when sharing adds namespaces.

```
  trait KeyStore {
      save(account, secrets) / load(account) -> Option<secrets> / delete(account)
  }
  Keychain   service "klenba", account "<username>@<server host>"
             macOS Keychain; Linux Secret Service (GNOME Keyring, KWallet)
  KeyFile    <data dir>/key, created with mode 0600, replaced atomically
  Memory     tests only
```

- **Choosing a backend.** By default the keychain is tried first, **before** anything is created on the server. If no keychain is reachable (headless, locked, or an SSH session without a session bus), the command stops, explains, and suggests `--key-file`. With `--key-file`, the warning is printed and the file backend is used. The choice is recorded in `config.toml`, so later commands use the same store.
- **Library:** the `keyring` crate, whose backends cover macOS Keychain and the Linux Secret Service. The exact version and API are settled at implementation time.
- **Core API addition.** `MasterKey` currently exposes no bytes. `klenba-core` adds `MasterKey::to_storage_bytes() -> Zeroizing<[u8; 32]>` and `MasterKey::from_storage_bytes(user_id, key_id, bytes)`, documented as being for a device's own key storage only. The alternative, re-deriving from the password on every start, contradicts the unattended-sync decision.

### D4. Password policy

zxcvbn estimates how many guesses a password would take. It detects dictionary words, names, dates, keyboard walks, repeats and common substitutions. The username, the server's hostname and `klenba` are passed in as known words, so passwords built from them score low.

- **Floor: score 3 of 4** ("safely unguessable: moderate protection from offline slow-hash attacks"). The server's database allows exactly that kind of attack, with every guess costing an Argon2id run.
- **Joined words are judged as words.** zxcvbn treats separators between words as random characters, so on its own it rates `margaret-files-2026` at about 10^11 guesses. A password with separators is therefore also estimated with them removed, and as its pieces guessed one after another (the product of each piece's guesses, times 10 for the separator). The weakest estimate must still reach 10^8 guesses. Removing separators alone was tried and is not enough (`margaretfiles2026` still scores about 10^8); the piece-by-piece estimate is what catches it. Random-word passphrases stay far above the floor (about 10^15 and up).
- **A refusal explains itself.** It gives zxcvbn's warning (for example "This is similar to a commonly used password") and its suggestions, and always adds: "A passphrase of four or more random words is strong and easy to remember."
- The check runs for every **new** password: signup, `password` and `recover`. It never runs on login, which must accept whatever password the account has.
- The policy lives only in the client, since the server never sees passwords. A modified client can skip it; that is accepted.

### D5. Signup: the recovery key is confirmed before the account exists

```
  klenba signup https://files.example.org 8f3c...e1
    1. check the URL (HTTPS, or localhost)            2. probe the key store
    3. GET invite -> "Creating account bob on files.example.org"
    4. password, twice, hidden; strength check; retry on mismatch or weak
    5. derive keys (Argon2id, default parameters; "this takes a moment")
    6. show the 24 words as a numbered 6x4 grid, with one plain warning:
       "Write these down. They are the only way into your account if you
        forget your password. Nobody, including your server's admin, can
        recover it for you."
    7. ask for 3 random positions; lenient matching (case, 4-letter
       prefixes); a wrong word says which one and asks again;
       offer to clear the screen afterwards
    8. POST signup -> device token
    9. save secrets to the key store, then write config.toml
```

The account is created on the server (step 8) only after the recovery key is confirmed (step 7). If the user stops before that, nothing exists and the invite stays usable. The key store is checked in step 2, before any work, so a missing keyring is found before the account exists.

### D6. The other flows

| Command | Server calls | Notes |
|---|---|---|
| `login <server> <user>` | prelogin, login | Unlocks the bundle and checks the namespace key unwraps before saving anything. No strength check. |
| `recover <server> <user>` | recover/bundle, recover | Reads the 24 words (pasted or typed; lenient), then a new password with the strength check. The other devices stay signed in, and the command tells the user so and suggests reviewing `klenba devices`. |
| `logout` | DELETE devices/{own} | Revokes this device first, then deletes secrets and config. If the server can't be reached, it refuses; `--force` wipes locally and warns that the device stays valid until revoked from another device. |
| `password` | account, PUT password | Asks for the current password and a new one (strength check); sends the expected `bundle_rev`. |
| `recovery-key` | account, PUT recovery-key | Asks for the password; shows and confirms the new words exactly as signup does. |
| `devices` / `devices revoke <id>` | devices, DELETE | Marks the current device. `<id>` may be any unique prefix of at least 6 hex digits. |
| `status` | account | Username, server, this device, usage and quota. |

Errors are one line, human first: "wrong username or password", "too many attempts; try again in 14 minutes", "this server needs HTTPS". There are no stack traces. A non-zero exit code means failure.

### D7. Prompts and non-interactive use

`trait Prompt { secret(label) -> String; line(label) -> String; say(text) }`. The terminal implementation reads secrets without echo. **When standard input is not a terminal, every prompt reads the next line from standard input, in order**, and nothing is echoed. One rule covers passwords and recovery words for scripts and tests, without a separate flag per input.

### D8. HTTPS only

`api::Client::new` returns an error for any URL that is not `https://`, unless the host is `localhost`, `127.0.0.1` or `::1`. The rule sits in the protocol client itself, so no future code path can skip it. The server's own tests use `http://127.0.0.1` and keep working.

### D9. Server addition: the bundle for recovery

```
  POST /v1/recover/bundle  {username, recovery_auth_key}
  <-- {bundle, bundle_rev}           401 on a wrong key or unknown user (same response)
```

It uses the same verifier, the same throttling (a failure counts as a failed attempt) and the same disabled-user handling (403) as `POST /v1/recover`. Handing the bundle to anyone *unauthenticated* was rejected: it would let anyone attempt offline password guessing without breaking into the server.

### D10. Testing

- **Library tests:** every flow with a scripted `Prompt`, the `Memory` key store and a real server in-process.
- **Binary tests:** the `klenba` binary with `KLENBA_HOME` in a temporary directory, `--key-file`, input on stdin, and a real server. They cover `signup`, then `login` on a "second computer", `status`, `devices`, `password`, `recovery-key`, `recover` and `logout`.
- **Server harness:** the server's test harness moves into `klenba-server` as a `test-support` feature (a `testing` module), so the client can dev-depend on it.
- **Keychain:** the real keychain backend is exercised by a test that runs only when a keychain is available, and is skipped with a notice otherwise (CI on Linux). The macOS runner arrives with `add-client-sync`.

## Risks / Trade-offs

- [macOS asks "allow access to the keychain item" again after each upgrade of an unsigned binary] → Choosing "Always Allow" works until the next build; code signing (with the Homebrew packaging) fixes it properly. Noted for the release work.
- [A Linux desktop session whose keyring is locked, or an SSH session without a session bus] → The command stops and says why; the user unlocks the keyring or opts into `--key-file`.
- [The recovery words stay in terminal scrollback] → Offer to clear the screen after confirmation, and say so in the warning.
- [The strength estimator is English-centric] → It still catches the common patterns (keyboard walks, dates, repeats). A strong non-English passphrase generally scores well because of its length and randomness.
- [A modified client skips the strength check] → Accepted: only that user's account is weakened, and no server-side check is possible without seeing passwords.
- [`logout --force` leaves a valid device token behind] → The warning says so and names `klenba devices revoke` on another device as the fix.

## Migration Plan

Nothing to migrate: this adds the first real client. The new server endpoint only adds to `/v1`, so existing clients and tests are unaffected.

## Open Questions

- Exact message wording, settled while implementing and reviewed in the binary tests.
