# Design

## Context

- **Stopping.** `klenba-server serve` hands `axum::serve` a shutdown future that is only `tokio::signal::ctrl_c()` (`main.rs`). Axum's graceful shutdown stops accepting, and waits for every request in flight. A `wait` (`sync::wait`) runs until a commit or its timeout, up to 90 seconds, so even Ctrl-C can take that long. The client's daemon already stops on Ctrl-C or SIGTERM, with a `select!` over both.
- **The restore plan.** `history::plan` builds `Step`s (`PutBack`, `BringBack`, each with its path) and a `Summary` of counts: `brought_back`, `put_back`, `folders`, `left_alone`, plus the paths it `cannot` restore, and `unreadable`. `history::run::describe` turns the summary into the lines shown before the question.

## Goals / Non-Goals

**Goals:**

- `docker stop` stops the home server within its grace, with a clean exit.
- Before confirming, the owner sees which files a restore brings back or puts back.

**Non-Goals:**

- Stopping the Worker: Cloudflare runs it.
- Listing the newer files a restore leaves alone: nothing happens to them.
- A pager or a `--list-all` option: 10 of each kind, then a count.

## Decisions

### D1. One stop, from either signal, that ends waits

- **`main.rs` stops on Ctrl-C or SIGTERM,** whichever comes first, as the daemon does.
- **`serve` ends the waits.** `AppState` gains a `stopping` watch, false until `serve`'s shutdown future completes. `sync::wait` races it alongside the namespaces' waits. When it turns true, the wait answers no namespaces changed, as a timeout does. The client treats that as "ask again", finds the server gone, and retries later as it does for any unreachable server.
- **The order:** the shutdown future first sets `stopping`, then completes, so axum's graceful shutdown finds only short requests left. The hourly cleaner task is aborted as now.
- *Instead:* a shorter graceful-shutdown timeout that drops requests. That would cut off a commit mid-flight, which the stop must let finish.

### D2. The summary keeps paths, and `describe` names them

- **`Summary`'s `brought_back`, `put_back` and `folders` become lists of paths,** filled where they are counted now. The counts are their lengths. `left_alone` stays a count.
- **`describe` adds, after the counts line,** a block for each kind that has any, in order:
  - "Put back to an earlier version:";
  - "Brought back:" (files);
  - "Folders brought back:".

  Each shows up to 10 paths, sorted, one per line and indented, then "and N more" when there are more.

  ```text
  Restoring your klenba folder as it was at 2026-10-01 08:04:
    1 file brought back, 1 newer file left alone.
    Brought back:
      split-check-2026-10-01.bin
  ```

- **10 is a constant** (`NAMED`), so a restore of a whole folder stays a screenful.

## Risks / Trade-offs

- **[A wait that ends early looks like "nothing changed"]** → It is what a timeout answers, and the client's next request finds the server stopped.
- **[Long paths make long lines]** → One per line, so a terminal wraps each on its own.

## Migration Plan

Nothing to migrate.
- The home server is stopped, and waiting to retire. Its image picks up the stop when it is next built.
- The client fix arrives with the next install.
