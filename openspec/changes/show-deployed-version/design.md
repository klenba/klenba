# Design

## Context

- The workspace version is `0.1.0` and has never changed. There are no tags. `klenba --version` comes from clap's `#[command(version)]`, which prints the package version.
- `GET /v1/health` answers `HealthResponse { status }` (`klenba-protocol`). The Worker answers it in `front.rs`, the home server in `http/mod.rs`, and `klenba-server health` parses it.
- The client already has `Client::health` (`api.rs`). `klenba status` (`account::status`) asks for the account and the devices, and shows the daemon's state from `status.json`, which the daemon writes (`sync/status.rs`).
- `klenba start` installs the service and restarts it on the current executable (`daemon/service.rs`). On macOS it runs a copy inside an app bundle. Either way, a running daemon keeps the program it started with.
- The owner deploys the Worker with `npx wrangler deploy`, which builds it with `worker-build` from their checkout.

## Goals / Non-Goals

**Goals:**
- The commit, read from the build itself rather than from anything a person must remember to set.
- Changing a commit recompiles only the binaries that show it.

**Non-Goals:**
- Proving which commit a deployment runs: a dirty build says it is dirty, not what the changes were.
- The home server's version.

## Decisions

### D1. The version is the abbreviated commit, plus `-dirty`

The build runs `git rev-parse --short HEAD`, then `git diff --quiet HEAD --`, which compares contents (`diff-index` compares the index's file times, so a file only touched would read as changed). If tracked files differ from the commit, `-dirty` is added. If either command fails (no git, or not a checkout), the version is `unknown`. Untracked files don't count, because a stray scratch file does not change the build.

- *`git describe --always --dirty`*: the same today, but once a tag exists it turns into `v0.2-3-g8c57aad`. A plain commit is the same shape always, and `git log <it>..main` takes it as it is.
- *An environment variable set at deploy* (`KLENBA_COMMIT=$(git …) npx wrangler deploy`): a forgotten variable means a wrong or empty answer. That is the problem this change is solving.
- *The `vergen` crate*: it does the same with a new build dependency, and `deny.toml`'s review covers build dependencies too. About twenty lines of build script do it without one.

### D2. One build script, shared by the two binaries that show the version

The script is `build/version.rs` at the repository root. `klenba-client` and `klenba-worker` each name it with `build = "../../build/version.rs"`, and it sets `KLENBA_COMMIT` for `env!`. Cargo accepts a build script outside the package; this was tried with a scratch crate. The cost is that `cargo package` would leave the script out, and neither crate is published.

- *Put it in `klenba-protocol`, which both binaries already use*: every commit would then recompile protocol, core, rules, server, client and Worker, not just the two binaries.
- *A copy in each crate*: two scripts that must agree.

### D3. The script reruns whenever the answer could change

The script prints `cargo:rerun-if-changed` for:
- the git directory's `HEAD` and `index`, and the common directory's `refs` and `packed-refs` (found with `git rev-parse --git-dir` and `--git-common-dir`, so worktrees work);
- every tracked file (`git ls-files`), so an edit after a clean build turns it `-dirty`.

Only paths that exist are printed, because Cargo reruns every time for a missing one. A tracked file deleted after a build therefore goes unnoticed until the next change. Watching `crates/` as a directory would not work: the Worker's build writes `crates/klenba-worker/build/`, so every build would rerun the script.

The `index` catches commits, checkouts and `git add`. Without these lines, Cargo would rerun the script only when its own package changes, and a Worker built after an edit to `klenba-rules` would still claim to be clean.

### D4. Health carries an optional `version`

`HealthResponse` gains `version: Option<String>`, with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
- The Worker answers `Some(KLENBA_COMMIT)`.
- The home server answers `None`, so its answer is unchanged.
- A client reading an answer without it, from a Worker deployed before this change, shows `unknown`.

Health stays public, as the owner chose. The commit tells a stranger which code runs. Matching it against fixed bugs is all that gives them, and the commit history isn't public.

### D5. `klenba status` shows both versions on one line

After the account lines, before the background sync:

```
Versions: this klenba 8c57aad, server 1a2b3c4
```

`status` asks for health alongside the account and devices, and any failure of that one request is `unknown`. It never fails `status`. Doing it this way adds no new failure modes for an endpoint that existed before.

### D6. The daemon records its version, and `status` compares

`DaemonStatus` gains `version: Option<String>` (serde default, so a file from an older daemon still reads). The daemon writes its `KLENBA_COMMIT` there each time it writes the file. `describe` takes this klenba's version. While the daemon is running and its version differs or is missing, it adds a note under the background sync line:

```
  the background sync runs klenba 1111111, not this one (8c57aad); `klenba start` restarts it on this one
  the background sync runs an older klenba that doesn't say which; `klenba start` restarts it on this one
```

The comparison is plain string inequality: two `unknown` builds compare equal, and nothing better is knowable then.

### D7. `klenba --version`

`#[command(name = "klenba", version = VERSION)]`, with `VERSION` as `concat!(env!("CARGO_PKG_VERSION"), " (", env!("KLENBA_COMMIT"), ")")`, prints `klenba 0.1.0 (8c57aad)`. The name matters: without it clap printed the package's, `klenba-client 0.1.0`. It runs no request.

## Risks / Trade-offs

- [Any edit to a tracked file reruns both build scripts and relinks both binaries] → those binaries depend on almost every crate anyway, so they mostly rebuild already. The script itself is a few `git` calls.
- [A dirty deploy shows `-dirty` but not what changed] → it at least shows that the deploy isn't a commit. Deploying from a clean tree is the habit to keep.
- [`unknown` from a build outside git, such as the Dockerfile's (which copies no `.git`)] → only the home server is built there, and it reports no version.

## Migration Plan

Nothing to migrate. Clients and the Worker can be updated in either order (D4). The live Worker reports its version from the owner's next deploy. Rolling back is deploying the previous commit, which then reports its own commit.
