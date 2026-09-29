# Spec Delta

## Purpose

Defines how the client judges a new password. The server stores material that allows offline guessing, so passwords must be strong enough to resist it. Weak ones are refused with an explanation and a better suggestion.

## ADDED Requirements

### Requirement: Strength floor
Every new password (at signup, when changing the password, and when recovering) SHALL be estimated with the zxcvbn algorithm and refused unless it scores at least 3 of 4. Existing passwords entered at login SHALL NOT be checked.

#### Scenario: Common password
- **WHEN** a user chooses `password123` at signup
- **THEN** it is refused

#### Scenario: Word and year
- **WHEN** a user chooses `Summer2026!`
- **THEN** it is refused

#### Scenario: Random passphrase
- **WHEN** a user chooses four unrelated random words, such as `plinth marmot cider oboe`
- **THEN** it is accepted

#### Scenario: Login is not judged
- **WHEN** a user logs in with an existing password that would now be refused
- **THEN** the login proceeds normally

### Requirement: Known words count against a password
The estimate SHALL treat the username, the server's hostname and the word `klenba` as known words, so passwords built from them score as if an attacker guessed them first.

#### Scenario: Password built from the username
- **WHEN** user `zorblax` on `files.example.org` chooses `Zorblax2026!`, which the estimator would otherwise rate as strong
- **THEN** it is refused

### Requirement: Refusals explain themselves
A refused password SHALL be explained with the estimator's warning and suggestions, followed by: "A passphrase of four or more random words is strong and easy to remember." The user SHALL then be asked for another password.

#### Scenario: Explanation
- **WHEN** a password is refused
- **THEN** the message gives a reason and the passphrase suggestion, and the user can try again without restarting the command
