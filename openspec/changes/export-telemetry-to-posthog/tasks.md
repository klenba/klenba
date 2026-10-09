# Tasks

## 1. Configuration and docs

- [x] 1.1 Add `destinations = ["posthog-logs"]` under `[observability.logs]` and `destinations = ["posthog-traces"]` under `[observability.traces]`, for the production Worker only (design D1, D2). Update `docs/server.md` ("Watch it on Cloudflare": logs also go to PostHog, what they hold and what never does) and `docs/release-setup.md` (creating the PostHog project and the two destinations, with the token in the destination's header only). Verify:
  - `npx wrangler types`, with and without `--env cloudtest`, reads the configuration without a warning;
  - `[env.cloudtest.observability.*]` names no destination;
  - `cargo test -p klenba-server --test server_doc` passes.
- [x] 1.2 (Owner) Create the PostHog project (US or EU region), and in Cloudflare's Observability → Destinations:
  - `posthog-logs`: type Logs, `https://<region>.i.posthog.com/i/v1/logs`;
  - `posthog-traces`: type Traces, `https://<region>.i.posthog.com/i/v1/traces`.

  Both use the header `Authorization: Bearer <project token>`, as `docs/release-setup.md` shows.

## 2. Ship and check

- [x] 2.1 (Owner) Release the next version (`docs/server.md`, Releasing). After an hour of normal syncing, check both destinations' status on Cloudflare's Destinations page, and record each as delivering or failing under `## Comments` in `proposal.md`.
- [x] 2.2 (Owner) The invite check (D4): run `curl https://api.klenba.app/v1/invites/<a made-up code>`, then search PostHog's logs for that code a few minutes later. Record whether it appears.
- [ ] 2.3 Apply what 2.1 and 2.2 found:
  - remove `posthog-traces` if it failed (D3);
  - set `invocation_logs = false` if the code appeared (D4);
  - update `docs/server.md` to match.

  If nothing needs changing, record that and tick this. Verify as in 1.1. A change ships with the next release, whose checks repeat 2.1 and 2.2.
- [x] 2.4 (Owner, or an agent through the PostHog connector) The APM check (D5): in PostHog, from the request lines, chart per route over the last week: requests, `ms` at p50 and p95, and the share with `status` ≥ 500. Save them as a dashboard. Record under `## Comments` what worked and what didn't. If PostHog can't chart them from the logs or traces it receives, propose the Worker sending its request line to PostHog as events instead (D5).
