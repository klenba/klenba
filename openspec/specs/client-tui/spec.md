# client-tui Specification

## Purpose
A full-screen terminal interface for looking through an account's folder history and putting things back, and for seeing the state of the account and its computers, without remembering paths, version numbers or times.

## Requirements

### Requirement: Starting
`klenba tui` SHALL open a full-screen interface for the signed-in account's synced folder. It SHALL refuse to start, saying why and changing nothing, when standard input or output is not a terminal, or when this computer is not signed in. It SHALL show the interface at once, with a loading message until the history has been fetched, so that a large history never looks like a hang; leaving SHALL work while it loads, and a history that cannot be fetched SHALL be said on the screen. It SHALL give the terminal back as it found it when it exits, however it exits, including after an error or an interrupt.

#### Scenario: Not at a terminal
- **WHEN** a script runs `klenba tui` with its output piped
- **THEN** the command fails with the exit code for a command it cannot use, saying it needs a terminal, and nothing is fetched or changed

#### Scenario: Not signed in
- **WHEN** a user runs `klenba tui` on a computer that is not signed in
- **THEN** the command fails with the not-signed-in exit code, as `klenba history` does

#### Scenario: A large history loads
- **WHEN** a user runs `klenba tui` and the history takes seconds to fetch
- **THEN** the interface is drawn at once with a loading message, and the browser replaces it when the history has arrived

#### Scenario: Leaving while it loads
- **WHEN** a user presses `q` or Ctrl-C before the history has arrived
- **THEN** the interface closes and the terminal is as before

#### Scenario: The history cannot be fetched
- **WHEN** the server cannot be reached while the history loads
- **THEN** the interface says so on the screen, and `r` tries again

#### Scenario: Leaving
- **WHEN** a user presses the quit key
- **THEN** the interface closes and the terminal shows the shell as before, with the cursor and input echo restored

### Requirement: Browsing history
The history view SHALL show the entries that were ever in a folder, files and folders, with those deleted since marked as deleted, starting at the whole synced folder. A person SHALL be able to enter a folder and go back up. For a selected file it SHALL show its versions as `klenba history <file>` lists them (number, local time, computer, size, current or last marked, renames noted). For a selected folder it SHALL show its changes as `klenba history <folder>` lists them, newest first, grouped by computer and minute. The view SHALL show the same history, names and numbers as the commands for the same path.

#### Scenario: A deleted file
- **WHEN** a file with two versions was deleted and the user opens its folder in the interface
- **THEN** the file is listed, marked as deleted, and selecting it shows both versions with version 2 marked as the last

#### Scenario: A folder's changes
- **WHEN** 212 files in a folder were deleted by one sync and the user selects the folder
- **THEN** a line shows the time, the computer and "deleted 212 files"

#### Scenario: Same as the command
- **WHEN** the user selects a path in the interface
- **THEN** the versions or changes shown are those `klenba history` prints for that path

#### Scenario: Refreshing
- **WHEN** the user asks to refresh
- **THEN** the history is fetched again and the view shows revisions saved since it was opened

### Requirement: Restoring from the interface
From a selected file version, the interface SHALL offer to restore the file to that version. From a selected folder change, it SHALL offer to restore the folder to just before it. A restore SHALL show what it will do, in the words `klenba restore` shows, before asking, and SHALL do nothing until the person confirms; declining or leaving SHALL change nothing. A confirmed restore SHALL do what `klenba restore` does for the same path and target: sync first, put back what is missing, never delete or move anything, keep what it replaces in the history, and sync after. The interface SHALL then show how many paths were restored and any the server refused because they changed meanwhile, with the reason.

#### Scenario: An earlier version
- **WHEN** a user selects version 2 of a file whose version 4 is current and confirms
- **THEN** the file has version 2's content, its history shows version 5 with that content, and the interface says it was restored

#### Scenario: Declined
- **WHEN** a user selects a restore, reads what it will do, and declines
- **THEN** nothing in the folder or on the server has changed

#### Scenario: What is shown is what is done
- **WHEN** a restore is confirmed
- **THEN** the paths it changes are those the confirmation named, and a path that changed on the server in the meantime is listed as not restored, with why, rather than overwritten

#### Scenario: Nothing to restore
- **WHEN** the selected version is already what the file holds
- **THEN** the interface says it is already as it was and changes nothing

#### Scenario: A sync cannot finish first
- **WHEN** the sync a restore starts with stops, for example because the server cannot be reached
- **THEN** the interface says nothing was restored and why, and stays open

### Requirement: Status and devices
The interface SHALL have a read-only view of the account, this computer, the other computers on the account with the time each was last seen, the storage used, and the background sync: the information `klenba status` and `klenba devices` show. It SHALL change nothing.

#### Scenario: Computers
- **WHEN** an account has this computer and a laptop
- **THEN** the view lists both by name, marking this one

#### Scenario: Server unreachable
- **WHEN** the server cannot be reached while the view is open
- **THEN** the view says so and keeps the last information it had, marked as old
