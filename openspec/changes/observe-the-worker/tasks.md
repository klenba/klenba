# Tasks

## 1. The request line

- [x] 1.1 Give each `front::Route` a fixed name (`Route::name`, design D2), and add `logging::request_line` and `logging::request`, which write the JSON line (D3). Verify with native unit tests in `klenba-worker`:
  - every route that `front::route` parses has a distinct name, and an unknown path is `not_found`;
  - `request_line("commit", "POST", 200, 34)` is a JSON object with exactly `route`, `method`, `status` and `ms`;
  - `front::route` on `/v1/invites/<code>` and `/v1/admin/users/<name>/quota` gives names that hold neither the code nor the name.
- [x] 1.2 Wrap `fetch` so it logs one line per front-door request, including requests refused before routing, with an `Err` logged as 500 (D3). Verify under Miniflare (`cargo test -p klenba-worker -- --ignored`), in a test that reads the Worker's log from the harness:
  - looking up a made-up invite code logs a line with `route` `invite` and `status` 404, and the code appears nowhere in the log;
  - an oversized sign-in body logs `route` `login` and `status` 413;
  - an unknown path logs `route` `not_found`.

  Also run `cargo clippy --workspace --all-targets -- -D warnings` and `cargo check -p klenba-worker --target wasm32-unknown-unknown`, both clean.

## 2. Logs and traces kept in Cloudflare

- [x] 2.1 Add `[observability]` with logs (invocation logs on) and traces to `wrangler.toml`, at the top level and under `[env.cloudtest]`, with no `destinations` and both envs keeping `routes = []` where they have it (D1). Document it in `docs/server.md` under "Running on Cloudflare": where to find the logs and traces in the dashboard, what the request line holds and leaves out, and that URLs in invocation logs and traces are kept 7 days (D4). Verify:
  - `npx wrangler types`, with and without `--env cloudtest`, reads the configuration without a warning (it does warn on a misspelled `observability` field; a deploy's dry run is left to the owner);
  - `cargo test -p klenba-server --test server_doc` passes.
- [ ] 2.2 (Owner) Deploy with `npx wrangler deploy`, sync once, and check the dashboard: Workers & Pages → klenba → Observability shows a `commit` request line and its trace, with its Durable Object and R2 spans. Record the result and the deployed version under `## Comments` in `proposal.md`.
