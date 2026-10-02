# Proposal

## Why

`docs/review-2026-10-02.md` listed about forty findings. `fix-four-review-findings` fixed the four that reached the live Worker most directly. The owner asked for all the rest to be fixed too. This change takes every remaining finding. Two of them cannot be fixed from the code, and say why below.

## What Changes

**Security**
- The home server never logs a presigned S3 URL: request errors are formatted without the URL.
- Login throttling stops locking out a user who knows the password. The address limit stays hard. The username limit refuses only attempts that fail, so a guesser is throttled and the owner is not.
- Argon2 parameters have a ceiling, as well as a floor, so a tampered bundle cannot make a client allocate terabytes or spin forever.
- The key bundle carries a generation, under a MAC keyed from the master key. A client refuses a bundle older than one it has already unlocked, so a server cannot roll back a password change or a recovery-key replacement.
- The client:
  - reads the recovery key in `recover` without echo;
  - accepts the invite code at a prompt, not only as an argument visible in `ps`;
  - keeps the device token in zeroizing memory;
  - encodes every path segment it puts in a URL;
  - treats a server entry named `.klenba` at the root as unreadable, never as files to sync.
- Core:
  - zeroizes the chunker's secret-derived table and the recovery words;
  - compares backup keys in constant time;
  - checks every entry name when metadata is decoded.

**Supply chain and operations**
- CI actions are pinned by commit, not tag.
- The Worker's Durable Objects record a schema version and migrate in order.
- Its rules' log lines reach `wrangler tail`.
- A failed schema answers 503 `unavailable`, a new error code.
- The test build's routes need a test token, so a throwaway deployment's routes are not open to anyone.
- The home server's backups use a temporary file of their own.
- Its image has a health check.
- `tower-http` is one version.

**Performance**
- A missing-chunk check takes at most 10 000 IDs, and a commit operation at most 100 000 chunks (48 GiB at the smallest chunk size). Both servers check chunk sizes in batches, and the changes feed reads revisions in one query per page.
- Uploads over quota are refused before their bytes are stored, on both servers.
- The home server passes upload bodies without copying them, and seals backups off the async runtime.
- The client:
  - has connect and read timeouts;
  - chunks, encrypts, decrypts and scans off the async runtime;
  - chunks each upload once;
  - computes each path's normalised form once per plan.

**Usability**
- `klenba sync` shows progress at a terminal.
- `klenba stop` reports a failure to remove the service.
- Exit codes say what kind of failure it was.
- The home server answers a malformed query string, or a `since` out of range, with a JSON 400.

**Code quality and tests**
- The code-quality findings, each as the review describes it.
- Property tests run the core decoders on random input in CI, plus an HKDF known-answer test against RFC 5869.
- The missing account and commit cases, server edge cases and Worker harness fixes from the review's testing section.

**Not fixed by this change**
- **The macOS CI runner runs as root.** Every non-root setup was blocked by macOS's Local Network privacy (`docs/ci-macos-runner.md`). Changing it needs the owner's Mac, not this code.
- **The real keychain is not exercised in CI.** That needs a desktop session on a runner.
- **Two upstream items:** Miniflare 5 has no stable release yet, so the alpha pin stays. A second `getrandom` comes only through `ring`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `accounts`: login throttling refuses only failed attempts by username.
- `key-hierarchy`: an Argon2 ceiling, and a bundle generation the client checks.
- `client-account`: the recovery key read without echo, the invite code at a prompt, and exit codes by kind.
- `client-sync`: progress at a terminal, and a root entry named `.klenba` treated as unreadable.
- `chunk-storage`: limits on IDs per check and chunks per operation, and quota checked before storing.
- `namespace-sync`: the chunk limit per operation, and `since` out of range.
- `server-admin`: no credentials in logs, and the image's health check.
- `background-sync`: `klenba stop` reports failures.

## Impact

Every crate, CI, the Dockerfile and the docs. The protocol gains two limits and the 503 `unavailable` error, documented in `docs/protocol.md`. The key bundle format gains a version, documented in `docs/format.md`. Existing bundles stay readable, and are rewritten in the new version at their next password or recovery-key change.
