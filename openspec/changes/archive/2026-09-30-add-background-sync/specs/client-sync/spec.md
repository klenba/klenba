# Spec Delta

## ADDED Requirements

### Requirement: One sync at a time
A sync run SHALL never apply changes while another run for the same account on the same computer is applying. `klenba sync` SHALL wait for a background cycle in progress to finish, saying that it is waiting if the wait is noticeable, and then run as usual.

#### Scenario: Manual sync during a background cycle
- **WHEN** the daemon is in the middle of a cycle and the user runs `klenba sync`
- **THEN** the command waits for the cycle to finish, then runs, and neither run duplicates or loses anything

#### Scenario: Confirming deletions for a paused daemon
- **WHEN** the daemon is paused on a mass deletion and the user runs `klenba sync --allow-deletes`
- **THEN** the command performs the deletions, and the daemon's next cycle finds nothing left to confirm
