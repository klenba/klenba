## MODIFIED Requirements

### Requirement: Argon2id parameters
The default Argon2id parameters SHALL be memory 64 MiB, iterations 3, parallelism 4. Parameters SHALL be stored in the key bundle alongside the salt so they can differ per user. Derivation SHALL refuse parameters weaker than memory 19 MiB, iterations 2, parallelism 1, and parameters above memory 4 GiB, iterations 64 or parallelism 64, before doing any work.

#### Scenario: Stored parameters are honoured
- **WHEN** a key bundle records non-default parameters within the bounds
- **THEN** derivation uses the recorded parameters

#### Scenario: Weak parameters are refused
- **WHEN** a key bundle records memory below 19 MiB or fewer than 2 iterations
- **THEN** derivation fails with a parameter error and no keys are produced

#### Scenario: Excessive parameters are refused
- **WHEN** a key bundle from the server records 1 TiB of memory
- **THEN** derivation fails with a parameter error at once, allocating nothing

## ADDED Requirements

### Requirement: Key bundle generation
A key bundle SHALL carry a generation and a MAC over all of its fields, keyed by a key derived from the master key. A new account's bundle SHALL be generation 1, and each password change, recovery-key replacement or recovery SHALL write the next generation. A bundle whose MAC does not verify SHALL be refused as tampered. A bundle without a generation, from before generations, SHALL be read as generation 0. A client SHALL remember the highest generation it has unlocked, and SHALL refuse a bundle with a lower one.

#### Scenario: A rolled-back bundle
- **WHEN** after a password change the server serves the bundle from before it
- **THEN** the client refuses it as older than the bundle it already unlocked

#### Scenario: A changed generation
- **WHEN** a bundle's generation, a namespace ID or a slot is altered
- **THEN** unlocking it fails its integrity check

#### Scenario: An old bundle
- **WHEN** a client unlocks a bundle written before generations
- **THEN** it reads as generation 0, and its next change writes a bundle with a generation and a MAC
