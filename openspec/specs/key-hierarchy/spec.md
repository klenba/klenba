# key-hierarchy Specification

## Purpose
Defines how a user's keys are generated, derived from a password or recovery key, wrapped for storage on an untrusted server, and unwrapped again on a client, so that the server can authenticate users without ever being able to decrypt their data.

## Requirements

### Requirement: Account key generation
When an account is created, the client SHALL generate, from a cryptographically secure random source, a 32-byte master key, a 32-byte namespace key for the user's root namespace, an X25519 keypair, and a 32-byte recovery key. Every generated symmetric key and keypair SHALL be assigned a random 128-bit `key_id`.

#### Scenario: Keys are independent per account
- **WHEN** two accounts are created, even with the same password
- **THEN** their master keys, namespace keys, keypairs, recovery keys and `key_id`s all differ

#### Scenario: Complete key bundle is produced
- **WHEN** an account is created
- **THEN** the result contains the recovery key (to show to the user once), the password auth key and the recovery auth key (to send to the server once so it can store verifiers), and a key bundle holding: the password salt and parameters, the master key wrapped by the password KEK, the master key wrapped by the recovery KEK, the namespace key wrapped by the master key, the X25519 private key wrapped by the master key, and the X25519 public key in plaintext

#### Scenario: Bundle holds no auth keys
- **WHEN** a key bundle is encoded for storage on the server
- **THEN** it contains neither the password auth key nor the recovery auth key

### Requirement: Password key derivation
The client SHALL stretch the password with Argon2id using a per-user random 16-byte salt and per-user parameters, and SHALL derive two distinct 32-byte keys from the result with HKDF-SHA256 under distinct labels: a password auth key and a password key-encryption key (KEK). The password auth key SHALL NOT be usable to unwrap any key.

#### Scenario: Derivation is deterministic
- **WHEN** the same password, salt and parameters are derived twice
- **THEN** both derivations produce identical auth keys and identical KEKs

#### Scenario: Salt changes everything
- **WHEN** the same password is derived with two different salts
- **THEN** the auth keys differ and the KEKs differ

#### Scenario: Auth key cannot unwrap
- **WHEN** the password auth key is used in place of the KEK to unwrap the master key
- **THEN** unwrapping fails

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

### Requirement: Recovery key derivation
The client SHALL derive a recovery auth key and a recovery KEK from the 32-byte recovery key with HKDF-SHA256 under labels distinct from the password labels, without password stretching.

#### Scenario: Recovery keys are distinct from password keys
- **WHEN** keys are derived from a recovery key and from a password
- **THEN** the recovery auth key, recovery KEK, password auth key and password KEK are pairwise different

### Requirement: Master key wrapped twice
The master key SHALL be stored only in wrapped form, once under the password KEK and once under the recovery KEK. Unwrapping either copy SHALL yield the identical master key.

#### Scenario: Unlock with password
- **WHEN** a client unwraps the password-wrapped master key with the correct password
- **THEN** it obtains the master key

#### Scenario: Unlock with recovery key
- **WHEN** a client unwraps the recovery-wrapped master key with the correct recovery key
- **THEN** it obtains the same master key as the password unlock

#### Scenario: Wrong password
- **WHEN** a client attempts to unwrap with an incorrect password
- **THEN** unwrapping fails with an authentication error and no key material is returned

### Requirement: Keys wrapped under the master key
The namespace key and the X25519 private key SHALL be stored wrapped under the master key. The X25519 public key SHALL be stored in plaintext.

#### Scenario: Unwrap namespace key
- **WHEN** a client holding the master key unwraps the wrapped namespace key
- **THEN** it obtains the namespace key and its `key_id`

#### Scenario: Wrapped keys are not interchangeable
- **WHEN** the wrapped private key is presented where the wrapped namespace key is expected
- **THEN** unwrapping fails

### Requirement: Namespace subkeys
The client SHALL derive from each namespace key, with HKDF-SHA256 under distinct labels, a content key, a metadata key, a name-tag key and a dedup key. The same namespace key SHALL always yield the same subkeys.

#### Scenario: Subkeys are separated
- **WHEN** subkeys are derived from one namespace key
- **THEN** the four subkeys are pairwise different and none equals the namespace key

#### Scenario: Subkeys are stable
- **WHEN** subkeys are derived from the same namespace key on two devices
- **THEN** both devices obtain identical subkeys

### Requirement: Password change
Changing the password SHALL require the current master key, SHALL produce a new salt, a new password auth key and a new password-wrapped master key, and SHALL NOT change the master key, the namespace keys, the recovery-wrapped master key, or any encrypted data.

#### Scenario: New password unlocks, old does not
- **WHEN** the password is changed and the new bundle is used
- **THEN** the new password unwraps the master key and the old password fails

#### Scenario: Data is untouched
- **WHEN** the password is changed
- **THEN** the namespace key and all previously encrypted data still decrypt with the same master key

### Requirement: Recovery
A client holding a valid recovery key SHALL be able to unwrap the master key and produce a new password-wrapped master key, new salt and new password auth key without the old password.

#### Scenario: Reset password with recovery key
- **WHEN** a user supplies a valid recovery key and a new password
- **THEN** the client produces a bundle in which the new password unwraps the original master key

### Requirement: Recovery key regeneration
A client holding the master key SHALL be able to generate a new recovery key, producing a new recovery-wrapped master key and a new recovery auth key. The previous recovery key SHALL NOT unwrap the new bundle.

#### Scenario: Old recovery key stops working
- **WHEN** a new recovery key is generated and the bundle updated
- **THEN** the new recovery key unwraps the master key and the old recovery key fails

### Requirement: Recovery key encoding
The recovery key SHALL be presented as 24 words from the BIP39 English wordlist encoding its 32 bytes plus checksum. Parsing SHALL be case-insensitive, SHALL tolerate extra whitespace, and SHALL accept each word's unique 4-letter prefix. A key with an unknown word, the wrong number of words, or a bad checksum SHALL be rejected with an error that identifies it as a mistyped recovery key.

#### Scenario: Round trip
- **WHEN** a recovery key is encoded to words and parsed back
- **THEN** the original 32 bytes are recovered

#### Scenario: Lenient input
- **WHEN** the words are entered in mixed case, with extra spaces, or as 4-letter prefixes
- **THEN** parsing succeeds with the same key

#### Scenario: Typo is caught
- **WHEN** one word is replaced by a different valid word
- **THEN** parsing fails with a checksum error before any unlock is attempted

### Requirement: Secret key handling
Secret key material SHALL be erased from memory when it is no longer in use and SHALL NOT appear in debug, log or error output.

#### Scenario: Debug output hides secrets
- **WHEN** a value holding a secret key is formatted for debugging or included in an error
- **THEN** the output contains no bytes of the key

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
