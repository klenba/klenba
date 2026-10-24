# Design

## Context

`klenba history` and `klenba restore` already do everything the TUI shows. The `history`
module is layered: `fetch` brings the revisions into the local state, `tree`, `versions`
and `timeline` answer questions over plain `Vec<Revision>`, `plan` turns a target into
steps, and `run::restore` runs sync, fetch, plan, describe, ask, commit and sync in one
turn with the background sync (`Syncer::turn`). `run::restore` talks to the person only
through the `Prompt` trait (`say`, `line`, `interactive`, `secret`).

## Goals / Non-Goals

**Goals:**
- One restore code path, so a restore from the TUI cannot differ from `klenba restore`.
- The browsing logic is testable without a terminal.

**Non-Goals:**
- No new server API, protocol or format.
- No editing of anything but through restore; no conflict, skipped or stash handling.

## Decisions

**D1. A `Prompt` that draws into the TUI, not a second restore.** The TUI calls
`history::run::restore` unchanged, with a `Prompt` whose `say` collects the describe lines,
and whose `line("Go ahead? [y/N] ")` shows them in a confirmation panel and returns `y` or
`n`. `restore` plans again inside its turn (after its own sync), so the plan the person
confirms is the plan committed. *Alternative:* split `restore_with` into prepare and
commit and hold the turn while the person reads. Rejected: holding the sync turn blocks the
daemon for as long as someone reads, and touches the safest code in the client. The cost of
D1 is that the TUI must call `restore` from a task that can wait for a key press: the
prompt is a channel to the UI loop. `secret` (a keychain password request) is shown as a
masked input panel too, since a locked keystore can ask for it mid-restore.

**D2. Pure view model, thin drawing.** A `State` (current folder, selection, panel) with
`update(State, Key) -> (State, Command)` and a `draw(&State, &mut Frame)`. Tests run
`update` over key sequences and check the state, and draw against ratatui's `TestBackend`
for a few screens. No test needs a real terminal.

**D3. Names ever in a folder.** `Tree::latest` only holds live entries, so a browser needs
a new pure function in `history`: from the revisions, the entries that were ever directly
inside a folder, each with its latest name and whether it is live or deleted, matched by
name as the sync matches names (normalized), most recent first or by name. Versions and
timeline views reuse `file_history` and `timeline`, so they agree with the commands by
construction.

**D4. Data is fetched once, then local.** Opening draws the screen at once with a loading panel, and runs `history::run::snapshot` (sync turn,
fetch) once. Browsing reads that `Vec<Revision>` and the device names; nothing touches the
server until refresh or restore. Status and devices fetch on opening that view and on
refresh, through the same calls as `klenba status` and `klenba devices`, split from their
printing if they are not already.

**D5. ratatui and crossterm.** The common pair, maintained, and `crossterm` is enough on
Linux and macOS (the client already assumes Unix). *Alternative:* cursive. Rejected: a larger
dependency tree and less control over the layout. Both new crates pass `cargo deny` before
the change lands; the version is whatever `cargo deny` accepts when the task runs.

**D6. Terminal safety.** Raw mode and the alternate screen are entered in a guard whose
`Drop` restores them, and `ratatui::init` installs a panic hook that restores them before the
message prints. Raw mode turns Ctrl-C into a key, so it is handled by the screen: it quits, or,
while a job runs, leaves the job where it is (the process exits at once, as Ctrl-C does for
`klenba restore`: before the commit nothing has changed, after it the next sync finishes the run).
Other keys are ignored while a job runs, so nothing can be asked twice.

**D7. A command, not the default.** `klenba tui` is explicit. `klenba` with no arguments
keeps printing help.

## Risks / Trade-offs

- [A confirmation drawn in the TUI could differ from the CLI's wording] → it prints
  `describe`'s lines verbatim; a test compares them.
- [The restore blocks the UI loop] → it runs on its own task and talks to the loop over a
  channel; the loop keeps drawing.
- [`docs/client.md` documents `klenba tui`, and a TUI wants a terminal] → `client_doc.rs` only
  runs `--help` for each documented command, and a separate test covers
  the refusal when not at a terminal.
- [Large histories make the browser slow] → each selection replays the history for its path (as
  `klenba history` does). Measured with 100,000 revisions in 1,000 files: about 90 ms to list the
  folder and 200 ms for a file in a release build (about 1 s in debug). So the detail of a moved
  selection is worked out when the keys stop, not on every key. That was measured on few files; with 243,000 revisions in as many files a folder or file takes 0.2 to 0.9 s the first time, so what is worked out is kept until the history is fetched again, and a folder or file visited again is instant. The first visit is still that slow; an index over the history would fix it, and would change code `klenba history` shares.

## Open Questions

- Key bindings and layout, settled while building from a running screen, and written down
  in `docs/client.md` with the tests that pin them.
