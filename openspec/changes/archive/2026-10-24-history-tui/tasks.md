# Tasks

## 1. Names ever in a folder

- [x] 1.1 Add the pure function listing the entries ever directly inside a folder, live or deleted, to `history`, with unit tests for a reused name, a deleted folder, a rename and case or Unicode differences; `cargo test -p klenba-client --lib history` passes

## 2. The command and the terminal

- [x] 2.1 Add `ratatui` and `crossterm`; `cargo deny check` and `cargo test -p klenba-core --test dependency_policy` pass
- [x] 2.2 Add `klenba tui` that refuses when stdin or stdout is not a terminal (usage exit code) and when not signed in (not-signed-in exit code); a test runs it with piped output and checks the code and message
- [x] 2.3 Enter raw mode and the alternate screen in a guard restored on drop, on panic and on interrupt (raw mode turns ctrl-c into a key, so it quits through the normal path); tests check the guard gives the terminal back on a normal exit, an early return and a panic

## 3. Browsing history

- [x] 3.1 Build the view model (`State`, keys, `update`) for entering and leaving folders and selecting entries, with tests over key sequences
- [x] 3.2 Draw the folder list and, for a selection, the file versions or folder changes using `file_history` and `timeline`; tests compare the lines with what `history::show::listing` prints for the same path
- [x] 3.3 Fetch once on opening and again on refresh; a test with a fake history checks a revision saved after opening appears after refresh and not before

## 4. Restoring

- [x] 4.1 Add the TUI `Prompt` (describe lines, confirm panel, masked secret) over a channel to the UI loop, and call `history::run::restore` from its own task; tests check the confirmation shows `describe`'s lines verbatim, and declining changes nothing
- [x] 4.2 Offer restore from a file version and from a folder change; a test in `tests/` against a test server restores version 2 of a file and a folder `--at` a deletion, and checks the folder and history match `klenba restore`
- [x] 4.3 Show the result: paths restored, paths the server refused with the reason, "already as it was", and a failed first sync that restored nothing; tests for each

## 5. Status and devices

- [x] 5.1 Show the account, this computer, the other computers with last seen, storage and background sync, reusing `klenba status` and `klenba devices`'s data (split from printing if needed); a test lists two computers and marks this one
- [x] 5.2 Show "server unreachable" with the last information marked old; a test with a failing client

## 6. Documentation and finish

- [x] 6.1 Add a section to `docs/client.md` with the keys and screens; `client_doc.rs` runs `klenba tui --help` and `cargo test --workspace` passes
- [x] 6.2 Run all of CI's checks locally (`.githooks/pre-push`), then try the screen in a real terminal (tmux) against a local test server: browse, decline a restore, restore a file version and a folder after a mass deletion, see the status, quit, and confirm the terminal is intact; time the browser on 100,000 revisions
