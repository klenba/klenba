# background-sync Specification

## Purpose
Keeps a computer's folder and the server in agreement without anyone running `klenba sync`: a per-user background daemon runs the same sync whenever either side changes, and when it cannot go ahead it pauses and says why instead of guessing.

## Requirements

### Requirement: The daemon
`klenba daemon` SHALL run in the foreground and sync the signed-in account's folder continuously, each cycle being a sync run with exactly the rules of `klenba sync`. It SHALL run one cycle when it starts. At most one daemon SHALL run per account on a computer: a second SHALL exit at once, saying one is already running.

#### Scenario: A change arrives without a command
- **WHEN** computer B runs the daemon and a file is added and synced on computer A
- **THEN** the file appears in B's folder within seconds, without anyone running a command on B

#### Scenario: A local change is sent without a command
- **WHEN** computer A runs the daemon and a file is edited in A's folder
- **THEN** the new version reaches the server within seconds

#### Scenario: Second daemon
- **WHEN** a daemon is running and `klenba daemon` is started again for the same account
- **THEN** the second one exits with a message that a daemon is already running, and the first keeps running

### Requirement: What starts a cycle
The daemon SHALL start a cycle when the folder changes, once changes have paused for 2 seconds or 30 seconds after the first change, whichever comes first. It SHALL also start one when the server reports a commit in the account's namespace, every 10 minutes, and after the computer wakes from sleep. A change that arrives during a cycle SHALL lead to one more cycle after it.

#### Scenario: Many files at once
- **WHEN** 500 files are copied into the folder while the daemon runs
- **THEN** they are uploaded in a few cycles, not one cycle per file

#### Scenario: Woken by the server
- **WHEN** another device commits a change while the daemon is idle
- **THEN** the daemon starts a cycle promptly, well before its 10-minute timer

#### Scenario: A missed change
- **WHEN** a change in the folder produces no event the daemon sees
- **THEN** it is synced within 10 minutes

### Requirement: Pausing instead of guessing
When a cycle needs a person to decide, the daemon SHALL change nothing, pause with the reason, and keep checking, resuming by itself as soon as a cycle can go ahead:
- a run that would need confirmation under the deletion guard rails SHALL pause until a cycle no longer needs it, such as after `klenba sync --allow-deletes`;
- a folder that is missing, unreadable, or empty on a different disk SHALL pause until it passes the folder checks again, checked at least every 30 seconds.

#### Scenario: Mass deletion while unattended
- **WHEN** another device deletes 40 synced files and the daemon's next cycle would delete them here
- **THEN** the daemon deletes nothing and pauses with a reason naming `klenba sync --allow-deletes`; after the user runs that command, the daemon resumes

#### Scenario: Drive unplugged
- **WHEN** the folder is on an external drive that is disconnected while the daemon runs
- **THEN** the daemon pauses without changing anything, and resumes syncing once the drive is reconnected

### Requirement: Offline and retrying
When the server cannot be reached, answers with an error or asks the client to slow down, or the key store is not available yet, the daemon SHALL mark itself offline and retry, waiting 1 second and then twice as long each time up to 60 seconds, and at least as long as the server asked. A change in the folder SHALL make it retry at once. When a retry succeeds it SHALL carry on normally, without a restart.

#### Scenario: Leaving the home network
- **WHEN** a laptop running the daemon moves between networks and the server is briefly unreachable
- **THEN** the daemon shows as offline, and syncs again on its own once the server can be reached

#### Scenario: Keychain not ready at login
- **WHEN** the daemon starts before the system keychain is available
- **THEN** it waits and retries instead of failing, and syncs once the keys can be read

### Requirement: Signed out
When the server rejects this device (it was revoked, or the account was signed out), the daemon SHALL stop and not be restarted by the service, leaving a status that says to sign in again and run `klenba start`.

#### Scenario: Revoked from another device
- **WHEN** this device is revoked with `klenba devices revoke` on another computer while its daemon runs
- **THEN** the daemon stops, and `klenba status` says the computer was signed out

### Requirement: Starting and stopping
`klenba start` SHALL install and start a per-user service that runs the daemon now and at every login: a systemd user service on Linux, a launch agent on macOS. Running it again SHALL replace the service. `klenba stop` SHALL stop the daemon and remove the service; when the service manager fails to stop it, `klenba stop` SHALL fail with the reason and leave the service installed, so it can be run again. Where no per-user service manager is available, `klenba start` SHALL fail and explain how to run `klenba daemon` another way. Neither command SHALL need administrator rights. The daemon SHALL fail with an error, not crash, when it cannot set up its handling of stop signals.

#### Scenario: Start
- **WHEN** a signed-in user runs `klenba start`
- **THEN** the daemon is running, and runs again after the user logs out and back in

#### Scenario: Stop
- **WHEN** the user runs `klenba stop`
- **THEN** no daemon runs, and nothing `klenba start` installed remains

#### Scenario: Stop fails
- **WHEN** `klenba stop` runs and systemd refuses to disable the service
- **THEN** the command fails with systemd's reason, and the service stays installed

#### Scenario: Not signed in
- **WHEN** `klenba start` runs with no account configured
- **THEN** it fails with the not-signed-in message and installs nothing

### Requirement: Logs
The daemon SHALL log one line for each cycle that changed something, each conflicted copy made, each reason items were newly skipped for an error (with how many and an example when there are several), and each change of state, and nothing for cycles with nothing to do. An item skipped in the cycle before SHALL NOT be logged again. On Linux the lines SHALL go to the service's journal; on macOS to a file under `~/Library/Logs/klenba/`, kept below a few megabytes.

#### Scenario: Quiet when idle
- **WHEN** the daemon runs for an hour with no changes on either side
- **THEN** it logs nothing in that hour

#### Scenario: Many links found at once
- **WHEN** the first cycle finds 3572 symbolic links in the folder
- **THEN** the daemon logs one line for them, and none for them in later cycles

### Requirement: Local network access on macOS
On macOS the daemon SHALL be able to reach a server on the local network once the user allows it, through the system's Local Network privacy setting. When macOS blocks it, the daemon's status SHALL say so and name the setting to change.

#### Scenario: Blocked
- **WHEN** macOS blocks the daemon from reaching a server on the local network
- **THEN** `klenba status` says local network access is blocked and names System Settings, Privacy & Security, Local Network

#### Scenario: Allowed
- **WHEN** the user allows klenba local network access
- **THEN** the daemon syncs with the server on the local network

### Requirement: Updates take effect
On Linux, when the klenba program a daemon was started from is replaced by a different version, the daemon SHALL switch to the new version by itself:
- within 10 seconds, or as soon as a cycle in progress ends, letting the cycle finish;
- without `klenba start`, a login or the service manager, so that a daemon started by hand with `klenba daemon` switches too;
- keeping its arguments and environment, and so the same account, folder and log;
- running one cycle once it has switched, as at any start.

The daemon SHALL switch only to a program that runs and reports a version different from its own. A replacement that reports the same version SHALL change nothing. A replacement that does not run SHALL leave the daemon running the version it has, and SHALL be logged once, with the reason. The daemon SHALL log the version it switches to.

On macOS, where the service runs its own copy of klenba that an update does not replace, the daemon SHALL keep running the version `klenba start` installed.

#### Scenario: Updated while idle
- **WHEN** the package manager installs a new version of klenba while the daemon is idle
- **THEN** within 10 seconds `klenba status` shows the background sync running the new version, and its log names the version it switched to

#### Scenario: Updated during a sync
- **WHEN** a new version is installed while the daemon is uploading files
- **THEN** the upload finishes, and the daemon switches to the new version after it

#### Scenario: Started by hand
- **WHEN** `klenba daemon` runs in a terminal and a new version is installed
- **THEN** the same command keeps running, now on the new version

#### Scenario: Reinstalled
- **WHEN** the same version of klenba is installed again over itself
- **THEN** the daemon keeps running, and logs nothing about it

#### Scenario: A replacement that does not run
- **WHEN** the program is replaced by a file that cannot be run
- **THEN** the daemon keeps syncing on the version it has, and logs once that the new program does not run, with the reason
