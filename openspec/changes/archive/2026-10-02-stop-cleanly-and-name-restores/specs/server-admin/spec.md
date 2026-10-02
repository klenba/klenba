# Spec Delta

## ADDED Requirements

### Requirement: Stopping
`klenba-server serve` SHALL stop when it receives SIGTERM, as when it receives Ctrl-C (SIGINT). It SHALL stop taking new requests, answer each `wait` in flight at once with nothing changed, as if its timeout had passed, let the other requests in flight finish, and exit with success. Nothing a request committed before the stop SHALL be lost.

#### Scenario: Docker stops it
- **WHEN** `docker stop` sends the server SIGTERM
- **THEN** the server exits with success well within Docker's 10-second grace, without being killed

#### Scenario: A client is waiting
- **WHEN** the server is asked to stop while a client's `wait` has 60 seconds left to run
- **THEN** that `wait` answers at once with no namespaces changed, and the server exits
