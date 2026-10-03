# client-account Specification

## Purpose
Defines the `klenba` commands that bring a computer into a klenba account and manage it afterwards: signing up with an invite, signing in, recovering a forgotten password, signing out, changing the password or recovery key, managing devices and checking status. The recovery key is confirmed before any account exists.

## Requirements

### Requirement: HTTPS-only servers
The client SHALL refuse any server URL that does not use `https://`, unless its host is `localhost`, `127.0.0.1` or `::1`. The refusal SHALL say the server needs HTTPS.

#### Scenario: Plain HTTP to a remote server
- **WHEN** a user runs `klenba login http://files.example.org bob`
- **THEN** the command fails, saying the server needs HTTPS, without contacting the server

#### Scenario: Local server
- **WHEN** a user runs `klenba login http://localhost:8080 bob`
- **THEN** the URL is accepted

### Requirement: One account per computer user
The client SHALL keep one account per computer user, in a configuration file in the platform's standard configuration location (`$XDG_CONFIG_HOME/klenba` or `~/.config/klenba` on Linux, `~/Library/Application Support/klenba` on macOS), overridable with `KLENBA_HOME`. The file SHALL hold the server URL, username, user ID, namespace ID, device ID and which key storage is in use, and SHALL NOT hold any secret. `signup`, `login` and `recover` SHALL refuse to run when an account is already configured, naming it and suggesting `klenba logout`.

#### Scenario: Already signed in
- **WHEN** a signed-in user runs `klenba login` for another account
- **THEN** the command fails, naming the current account and suggesting `klenba logout`

#### Scenario: Config holds no secrets
- **WHEN** a user has signed up and the configuration file is inspected
- **THEN** it contains the server URL, username and IDs, and no password, auth key, device token, master key or recovery word

### Requirement: Signup
`klenba signup <server> [invite-code]` SHALL take the invite code from the command line, or, when it is not given, ask for it, so that it need not appear in the list of running programs. It SHALL look up the invite, show the username and server it is for, ask for a new password twice (hidden), check it against the password policy, and derive the account's keys. It SHALL then show the 24-word recovery key once, numbered, with a warning that it is the only way into the account without the password and that nobody else can recover it. It SHALL ask for three randomly chosen words back, and only after all three are correct create the account on the server, store the device's secrets and write the configuration.

#### Scenario: Successful signup
- **WHEN** a user signs up with a valid invite, a strong password entered twice, and the three requested words
- **THEN** the account exists on the server, this device is signed in, and `klenba status` shows the account

#### Scenario: Invite code asked for
- **WHEN** a user runs `klenba signup <server>` without an invite code
- **THEN** klenba asks for the invite code before anything else, and signup continues with it

#### Scenario: Passwords differ
- **WHEN** the two password entries differ
- **THEN** the user is asked again, and nothing is created

#### Scenario: Abandoned before confirming the words
- **WHEN** the user stops the command after seeing the recovery key but before confirming it
- **THEN** no account exists on the server, nothing is stored on the device, and the invite can still be used

#### Scenario: Invalid invite
- **WHEN** the invite code is unknown, used or expired
- **THEN** the command fails saying the invite is not valid, before asking for a password

### Requirement: Recovery word confirmation
When confirming a recovery key, the client SHALL ask for words at three distinct random positions, SHALL accept any case and any unique prefix of at least 4 letters, and on a wrong word SHALL say which position was wrong and ask again. After confirmation it SHALL offer to clear the screen.

#### Scenario: Prefix accepted
- **WHEN** the requested word is `abandon` and the user types `ABAND`
- **THEN** it is accepted

#### Scenario: Wrong word
- **WHEN** the user types a wrong word for position 7
- **THEN** the client says word 7 is wrong and asks again, and nothing is created until all three are right

### Requirement: Login
`klenba login <server> <username>` SHALL ask for the password, derive the auth key from the salt and parameters prelogin returns, sign in, and unlock the returned key bundle, checking that the namespace key unwraps, before storing anything. It SHALL NOT apply the password policy. A wrong password or unknown username SHALL produce the message "wrong username or password".

#### Scenario: Second computer
- **WHEN** a user logs in on a second computer with the right password
- **THEN** that computer is signed in and appears in `klenba devices`

#### Scenario: Wrong password
- **WHEN** a user logs in with a wrong password
- **THEN** the command fails with "wrong username or password" and nothing is stored

#### Scenario: Throttled
- **WHEN** the server answers 429
- **THEN** the command fails saying how long to wait

### Requirement: Recover
`klenba recover <server> <username>` SHALL read the 24 recovery words without showing them as they are typed or pasted (with lenient matching), fetch the key bundle with the recovery auth key, ask for a new password twice with the password policy applied, set it on the server, and sign this device in. It SHALL tell the user that their other devices are still signed in and suggest reviewing `klenba devices`.

#### Scenario: Forgotten password
- **WHEN** a user recovers with the correct words and a strong new password
- **THEN** this device is signed in, `klenba login` elsewhere works with the new password, and the old password no longer works

#### Scenario: The words are not shown
- **WHEN** a user types the recovery words at a terminal
- **THEN** they are not echoed, and are not left on the screen

#### Scenario: Mistyped words
- **WHEN** the words fail their checksum
- **THEN** the command says the recovery key was mistyped before contacting the server

### Requirement: Logout
`klenba logout` SHALL stop and remove the background service if it is installed, revoke this device on the server, then delete its stored secrets, its configuration and its sync state, but never the synced files themselves. Before deleting the sync state, it SHALL put back, as the next sync would, anything an interrupted sync had moved aside to `.klenba`. If something cannot go back in place, it SHALL refuse, changing nothing and naming where the item is, even with `--force`. Deleting the sync state SHALL never delete an item moved aside. If the server cannot be reached it SHALL refuse, unless `--force` is given, in which case it SHALL delete the local secrets, configuration and sync state and warn that the device stays valid on the server until revoked from another device.

#### Scenario: Signing out
- **WHEN** a signed-in user runs `klenba logout`
- **THEN** the device's token no longer works on the server, and no secret or configuration for the account remains on the computer

#### Scenario: Server unreachable
- **WHEN** the server cannot be reached
- **THEN** `klenba logout` fails and changes nothing, and `klenba logout --force` removes the local data with a warning naming `klenba devices revoke`

#### Scenario: Files stay, sync state goes
- **WHEN** a user who has synced files runs `klenba logout`
- **THEN** the files in the folder are untouched, and the sync state database and the folder's `.klenba` directory are removed

#### Scenario: Background sync stops
- **WHEN** a user whose daemon runs through `klenba start` runs `klenba logout`
- **THEN** no daemon runs afterwards and the background service is removed

#### Scenario: A sync stopped while moving a file
- **WHEN** a sync stops after moving a file aside to `.klenba` but before putting it at its new place, and the user then runs `klenba logout` or `klenba logout --force`
- **THEN** the file is back in the folder, and only then is `.klenba` removed

#### Scenario: A parked file cannot go back
- **WHEN** a file moved aside cannot go back, because its place is now taken
- **THEN** `klenba logout` fails, naming where the file is, and removes nothing

### Requirement: Password change
`klenba password` SHALL ask for the current password and a new one (twice, with the password policy applied), and change the password on the server, sending the bundle revision it read. Afterwards the old password SHALL no longer work.

#### Scenario: Password changed
- **WHEN** a user changes their password
- **THEN** logging in elsewhere works with the new password and fails with the old one

#### Scenario: Wrong current password
- **WHEN** the current password is wrong
- **THEN** the command fails and nothing changes

### Requirement: Recovery key replacement
`klenba recovery-key` SHALL ask for the password, generate a new recovery key, show and confirm it exactly as signup does, and replace it on the server. Afterwards the old recovery key SHALL no longer work.

#### Scenario: Key replaced
- **WHEN** a user replaces their recovery key and confirms the new words
- **THEN** `klenba recover` works with the new words and fails with the old ones

### Requirement: Devices
`klenba devices` SHALL list the account's devices with name, last-seen time and ID, marking the current one. `klenba devices revoke <id>` SHALL revoke the device whose ID starts with `<id>`, which SHALL be at least 6 hexadecimal digits and match exactly one device.

#### Scenario: Revoke by prefix
- **WHEN** a user runs `klenba devices revoke` with the first 8 digits of another device's ID
- **THEN** that device is revoked

#### Scenario: Ambiguous or short prefix
- **WHEN** the prefix is shorter than 6 digits or matches several devices
- **THEN** the command fails and nothing is revoked

### Requirement: Status
`klenba status` SHALL show the username, server, this device's name and ID, and the storage used against the quota (or "unlimited"). It SHALL show the commit this klenba was built from and the commit the server reports, or `unknown` for the server when it can't be reached or reports none. It SHALL also show whether the background daemon is running and, if it is, its state (idle, syncing, paused, offline or stopped), since when, the time of the last successful sync, the reason when it is paused, offline or stopped, and what the last cycle skipped: one line per reason, naming the item when there is one and giving the count and one example when there are several, or every item on its own line with `--skipped`. When the running daemon was built from a different commit from this klenba, or does not say which, `klenba status` SHALL say so and that `klenba start` restarts it on this klenba. When the server can't be reached, it SHALL still show everything this computer knows locally, say in place of the storage that the server can't be reached and why, and exit successfully. When no account is configured it SHALL say so and suggest `klenba signup` or `klenba login`.

#### Scenario: Signed in
- **WHEN** a signed-in user runs `klenba status`
- **THEN** it shows their username, server, device and usage

#### Scenario: Daemon paused
- **WHEN** the daemon is paused on a mass deletion and the user runs `klenba status`
- **THEN** it shows that the daemon is paused, since when, and that `klenba sync --allow-deletes` will let it continue

#### Scenario: No daemon
- **WHEN** no daemon is running and the user runs `klenba status`
- **THEN** it says background sync is not running and suggests `klenba start`

#### Scenario: Server unreachable
- **WHEN** the server is down and a signed-in user runs `klenba status`
- **THEN** it shows their username, server, this computer's name and ID and the background sync's state, says the server can't be reached and why instead of the storage, shows the server's version as `unknown`, and exits successfully

#### Scenario: Versions
- **WHEN** a klenba built from `8c57aad` runs `klenba status` against a server that reports `1a2b3c4`
- **THEN** it shows `8c57aad` as this klenba's version and `1a2b3c4` as the server's

#### Scenario: Server reports no version
- **WHEN** the server's health answer has no `version`, as from a Worker deployed before this change or from the home server
- **THEN** `klenba status` shows the server's version as `unknown`

#### Scenario: Background sync runs an older klenba
- **WHEN** klenba was rebuilt at a new commit while the background sync kept running the old one, and the user runs `klenba status`
- **THEN** it shows which commit the background sync runs, and that `klenba start` restarts it on this klenba

#### Scenario: Many items skipped for one reason
- **WHEN** the daemon's last cycle skipped 3572 symbolic links and the user runs `klenba status`
- **THEN** it shows one line for them, with the count and one link's path, and says `klenba status --skipped` lists them all

#### Scenario: Every skipped item
- **WHEN** the user runs `klenba status --skipped`
- **THEN** it lists each of the 3572 links on its own line

### Requirement: Version
Every klenba SHALL know the git commit it was built from: abbreviated, with `-dirty` appended when it was built from a tree with uncommitted changes to tracked files, or `unknown` when it was built without git. `klenba --version` SHALL print the package version and that commit, as `klenba 0.1.0 (8c57aad)`.

#### Scenario: Which klenba this is
- **WHEN** a klenba built from commit `8c57aad` with no uncommitted changes runs `klenba --version`
- **THEN** it prints `klenba 0.1.0 (8c57aad)` and exits successfully, without contacting a server

### Requirement: Errors and input
Commands SHALL report failures as one plain line and exit with a status that says what kind of failure it was, as `docs/client.md` lists: 1 for anything else, 2 for a usage error, 3 for a wrong password, recovery key or token, 4 when not signed in, 5 when already signed in, 6 when the keychain or key file cannot be used, 7 when the server refused, 8 when the server cannot be reached or failed, 9 when a sync waits for confirmation, 10 for a problem with the synced folder, and 11 when the person stopped the command. When standard input is not a terminal, every prompt SHALL read the next line of standard input instead, without echoing it.

#### Scenario: Scripted signup
- **WHEN** `klenba signup` runs with standard input supplying the password twice and then the three requested words
- **THEN** it completes without a terminal

#### Scenario: Failure exit code
- **WHEN** `klenba status` runs on a computer that is not signed in
- **THEN** it prints one line saying so and exits with status 4

### Requirement: Times in local time
Every time klenba shows, in `klenba status`, `klenba devices` and the background sync's log file, SHALL be in the computer's local time zone, written as `YYYY-MM-DD HH:MM` (with seconds in the log file).

#### Scenario: Status in local time
- **WHEN** the computer's time zone is nine and a half hours ahead of UTC and the last sync was at 03:34 UTC
- **THEN** `klenba status` shows the last sync at 13:04 local time on the same date

#### Scenario: Devices in local time
- **WHEN** a user runs `klenba devices`
- **THEN** each device's last-seen time is shown in the computer's local time zone

### Requirement: Requests that end
The client SHALL give up connecting to a server after 10 seconds, and a request after five minutes without receiving anything, which is longer than the longest wait for changes. Every value it puts in a URL path SHALL be percent-encoded, so that no value can change which route a request takes.

#### Scenario: A connection that died quietly
- **WHEN** the server stops answering in the middle of a sync
- **THEN** the sync fails with a network error rather than waiting forever

#### Scenario: A value with a slash
- **WHEN** an invite code, username or backup name contains `/`, `?` or `#`
- **THEN** the request goes to the route for that value, with the characters encoded
