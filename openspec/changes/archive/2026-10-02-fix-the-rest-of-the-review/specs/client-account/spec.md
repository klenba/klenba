## MODIFIED Requirements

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

### Requirement: Errors and input
Commands SHALL report failures as one plain line and exit with a status that says what kind of failure it was, as `docs/client.md` lists: 1 for anything else, 2 for a usage error, 3 for a wrong password, recovery key or token, 4 when not signed in, 5 when already signed in, 6 when the keychain or key file cannot be used, 7 when the server refused, 8 when the server cannot be reached or failed, 9 when a sync waits for confirmation, 10 for a problem with the synced folder, and 11 when the person stopped the command. When standard input is not a terminal, every prompt SHALL read the next line of standard input instead, without echoing it.

#### Scenario: Scripted signup
- **WHEN** `klenba signup` runs with standard input supplying the password twice and then the three requested words
- **THEN** it completes without a terminal

#### Scenario: Failure exit code
- **WHEN** `klenba status` runs on a computer that is not signed in
- **THEN** it prints one line saying so and exits with status 4

## ADDED Requirements

### Requirement: Requests that end
The client SHALL give up connecting to a server after 10 seconds, and a request after five minutes without receiving anything, which is longer than the longest wait for changes. Every value it puts in a URL path SHALL be percent-encoded, so that no value can change which route a request takes.

#### Scenario: A connection that died quietly
- **WHEN** the server stops answering in the middle of a sync
- **THEN** the sync fails with a network error rather than waiting forever

#### Scenario: A value with a slash
- **WHEN** an invite code, username or backup name contains `/`, `?` or `#`
- **THEN** the request goes to the route for that value, with the characters encoded
