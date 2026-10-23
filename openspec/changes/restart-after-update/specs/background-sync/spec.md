## ADDED Requirements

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
