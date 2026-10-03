# Proposal

Status: ready-for-agent

## Why

klenba runs on Cloudflare at `api.klenba.app`, and nothing about its requests is kept. The Worker writes its few log lines to the console, which only `wrangler tail` shows while someone is watching it. When a sync fails or gets slow, there is no record of which requests failed, how long they took, or where the time went: the front door, a Durable Object, or R2.

## What Changes

- **Cloudflare keeps the Worker's logs and traces.** `wrangler.toml` turns on Workers Observability for the production Worker and for `cloudtest`:
  - logs: every console line, and Cloudflare's own invocation log for each request, with its outcome and CPU time;
  - traces: each request, and its calls to Durable Objects and R2, with their durations.

  Everything is kept in the owner's Cloudflare account and sent nowhere else.
- **One log line per API request**, as a JSON object that the dashboard can filter and group by: the route's name (such as `commit` or `download`), the method, the status and the duration in milliseconds. It holds no path, because paths can carry invite codes, usernames, and namespace and chunk IDs. It also holds no client address, token or username.
- **`docs/server.md`** says where to find the logs and traces on Cloudflare, and what the request line holds.
- **Not here:**
  - the home server, which is due to be retired;
  - sending telemetry to an outside provider over OpenTelemetry (a few lines in `wrangler.toml`, if it is ever wanted);
  - metrics of our own, which Cloudflare cannot export yet;
  - Cloudflare's real-time Issues.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`: a server on Cloudflare keeps logs and traces of its requests in Cloudflare, and logs one line per API request without paths or credentials.

## Impact

- `crates/klenba-worker`:
  - a name for each route in `front.rs`;
  - the request line in `logging.rs`, written by `fetch` in `lib.rs`;
  - `[observability]` in `wrangler.toml`, at the top level and in `[env.cloudtest]`.
- `docs/server.md`: watching the Worker on Cloudflare.
- The owner's Cloudflare account: the next deploy starts keeping logs and traces. Workers Logs and traces count against the Workers Paid plan's included events. At klenba's traffic (one user) that is far below the allowance.
- No new crates, and no change to the API or the client.

## Comments

- 2026-10-04: the release jobs deployed this with `v0.1.0`, and the Worker now runs `v0.1.1` (`a718302`). The owner checked the dashboard: the request lines (such as `{"route":"wait","method":"POST","status":200,"ms":50056}`, with no path or credentials) and the traces both work. The traces show the calls to the Durable Objects and their SQL statements, without values. The owner then asked for APM, which this change left out. That goes to `export-telemetry-to-posthog`.
