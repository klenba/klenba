# Tasks

## 1. The build records its commit

- [x] 1.1 Add `build/version.rs` (design D1, D3), which sets `KLENBA_COMMIT`. Name it with `build = "../../build/version.rs"` in `klenba-client` and `klenba-worker` (D2), and print it from `klenba --version` (D7). Document `klenba --version` in `docs/client.md`. Verify:
  - a test in `crates/klenba-client/tests/binary.rs` runs `klenba --version` and gets `klenba <CARGO_PKG_VERSION> (<commit>)`, where `<commit>` is `git rev-parse --short HEAD`, with `-dirty` exactly when `git diff --quiet HEAD --` fails;
  - by hand: an edit to a tracked file under `crates/klenba-rules`, then `cargo build -p klenba-client`, prints `-dirty`; reverting the edit and building again prints the plain commit;
  - `cargo test -p klenba-client --test client_doc` passes.

## 2. The Worker's health answers its version

- [x] 2.1 Add the optional `version` to `HealthResponse` (D4). Have the Worker's health answer `Some(env!("KLENBA_COMMIT"))`, and the home server keep answering `None`. Update `GET /v1/health` in `docs/protocol.md`. Add "What is deployed" to `docs/server.md` under "Running on Cloudflare": `curl https://api.klenba.app/v1/health` and `git log <version>..main`. Verify:
  - `klenba-protocol`'s samples: `health` (unchanged, `{"status":"ok"}`) round-trips with `version: None`, so `None` serializes without the field; `health_with_version` round-trips with one;
  - a health test in `crates/klenba-worker/tests/workerd.rs` asserts `version` is the commit computed as in 1.1, or only that it is there for a deployed Worker (`cargo test -p klenba-worker -- --ignored`);
  - `cargo test -p klenba-server` passes unchanged, including `klenba-server health`, along with `protocol_doc` and `server_doc`;
  - `cargo check -p klenba-worker --target wasm32-unknown-unknown` is clean.

## 3. `klenba status` shows the versions

- [x] 3.1 `klenba status` asks for health alongside the account and devices, and shows `Versions: this klenba <commit>, server <version or unknown>` (D5). Update `docs/client.md`. Verify:
  - in `crates/klenba-client/tests/flows.rs` (`status_without_the_server`), `status` with the server stopped shows this klenba's commit and `server unknown`, and succeeds; restarted, the test server (the home server, which reports no version) still shows `server unknown`;
  - the line's formatting is unit-tested for a known server version.
- [x] 3.2 The daemon writes its `KLENBA_COMMIT` in `status.json`, and `describe` notes a running daemon whose version differs or is missing (D6). Document the note in `docs/client.md` under the background sync's status. Verify:
  - unit tests in `sync/status.rs`: same version, no note; a different version, the note naming it and `klenba start`; no version (an older daemon's file), the "doesn't say which" note; not running, no note;
  - a `status.json` without `version` still reads.

  Then run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`, all clean.

## 4. Deploy

- [x] 4.1 (Owner) Deploy from a clean tree on `main` with `npx wrangler deploy`. Check that `curl https://api.klenba.app/v1/health` answers `version` equal to `git rev-parse --short HEAD`, and that `klenba status` shows it. Record the result under `## Comments` in `proposal.md`.
