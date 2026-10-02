## MODIFIED Requirements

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
