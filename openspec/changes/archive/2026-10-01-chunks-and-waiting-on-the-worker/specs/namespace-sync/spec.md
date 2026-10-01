# Spec Delta

## MODIFIED Requirements

### Requirement: Change notification
`POST /v1/wait` SHALL take a map of namespace IDs to cursors and a timeout. It SHALL return at once the namespaces whose sequence value is already past their cursor; otherwise it SHALL return within about 10 seconds of a commit advancing one of them, or an empty list when the timeout passes. The timeout SHALL default to 50 seconds and SHALL be capped at 90 seconds.

#### Scenario: Already behind
- **WHEN** a client waits with a cursor older than the namespace's sequence value
- **THEN** the server returns that namespace immediately

#### Scenario: Woken by a commit
- **WHEN** a client is waiting and another device commits to the namespace
- **THEN** the waiting request returns that namespace within about 10 seconds, well before the timeout

#### Scenario: Nothing happens
- **WHEN** no commit happens during the timeout
- **THEN** the server returns an empty list after the timeout
