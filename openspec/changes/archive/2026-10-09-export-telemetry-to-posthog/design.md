# Design

## Context

- `wrangler.toml` turns on `[observability]`, with logs (invocation logs included) and traces, for the production Worker. `[env.cloudtest]` repeats it, since environments don't inherit `[observability]`.
- The Worker writes one JSON request line per API request (`logging.rs`): `route`, `method`, `status`, `ms`, with no path or credentials.
- Cloudflare can export a Worker's logs and traces over OpenTelemetry (JSON, not protobuf) to destinations set up at account level in the dashboard. In `wrangler.toml`, `destinations = [...]` under `[observability.logs]` or `[observability.traces]` names them. `persist` (default `true`) also keeps Cloudflare's own copy. Infrastructure metrics and custom metrics can't be exported.
- Cloudflare's PostHog guide (updated 2026-10-02) covers logs only (`https://<region>.i.posthog.com/i/v1/logs`, `Authorization: Bearer phc_…`), and says PostHog doesn't accept traces over OTLP. PostHog's own docs describe a traces endpoint, `/i/v1/traces`, for any OTel client.
- In the owner's dashboard, Cloudflare showed IDs in URL paths as `REDACTED`. Whether an export redacts them too isn't documented.

## Goals / Non-Goals

**Goals:**
- Request rates, latency percentiles and error rates per route over time, in PostHog.
- No credential or invite code leaves Cloudflare.
- No code in the Worker, and no PostHog token in the repository.

**Non-Goals:**
- PostHog's SDKs, or events from the client.
- Choosing a second provider now. That happens only if D5's check fails.

## Decisions

### D1. Export through Cloudflare's destinations, not from the Worker's code

Cloudflare sends the logs and traces it already collects, so nothing in `crates/klenba-worker/src` changes, and the token lives only in the destination's header in the Cloudflare dashboard. The Worker's request line already holds what the charts need.

- *Sending from the Worker with PostHog's capture API*: a token in a Worker secret, and code on every request path. A failure there could slow or break requests, while export happens outside them.

### D2. Production only, everything kept, nothing sampled

- The destinations go under the top-level `[observability.logs]` and `[observability.traces]`. `[env.cloudtest.*]` gets none, so the throwaway deployment exports nothing.
- `persist` stays at its default (`true`), so Cloudflare's 7-day dashboard keeps working beside PostHog. From December 2026 Cloudflare bills persisted data by volume, which at one user's traffic is small.
- No `head_sampling_rate`: every request is exported. Percentiles from a few hundred requests a day need all of them.

### D3. Traces are an experiment with a fallback

Both destinations are named in `wrangler.toml`. After the release deploys them, Cloudflare's destination page shows each one's status.
- `Last: n minutes ago` for `posthog-traces` means it works, and it stays.
- `Error` means it doesn't, and task 2.3 removes it from `wrangler.toml`. Leaving a failing destination configured would only collect errors.

### D4. Invite codes and credentials stay out

Before trusting the export, the owner looks up a made-up invite code against the production Worker (`curl https://api.klenba.app/v1/invites/<code>`) and searches PostHog's logs for it.
- If it's absent, as the `REDACTED` paths suggest it will be, nothing changes.
- If it's present, `invocation_logs` goes to `false` (and `posthog-traces` is dropped if it carries the URL). The Worker's request line, which never holds a path, keeps the charts possible. Cloudflare's per-request log is then lost from Cloudflare's dashboard too. That's the price, since Cloudflare can't export one kind of log without the other.

`Authorization` headers already arrive masked (`********`) in Cloudflare's logs, and request bodies are never logged.

### D5. The APM check decides whether PostHog stays

PostHog is the owner's choice, but its fit for APM charts isn't documented. Its pages describe searching logs and exploring traces rather than percentile charts. The last task is the owner (or an agent, through the PostHog connector once it is signed in) building, from the request lines, three charts per route over a week: requests, `ms` at p50 and p95, and the share of `status` ≥ 500. If PostHog can't, that is recorded with what it can do. PostHog's own guidance puts percentiles on traces (its APM view) and on metrics, which Cloudflare can't export, so logs alone may not chart.

The fallback keeps PostHog: a next change has the Worker send its request line (`route`, `status`, `ms`) to PostHog's capture API as one event per request. PostHog's Trends charts percentiles of an event's number property, broken down by another, as standard product analytics. D1's objection is met by sending it after the answer, through the request's `waitUntil`, so a slow or failed send never delays or breaks a request. The cost is a project token in a Worker secret, and one outbound request per API call.

- *Instead:* another provider, such as Honeycomb or Grafana Cloud. That means setting everything up again, and is kept for if PostHog can't chart events either.

## Risks / Trade-offs

- [Telemetry now leaves Cloudflare: request metadata, client addresses and locations, SQL statement text] → never contents, names or keys. The docs say what goes where, and D4 checks the sensitive case.
- [PostHog's pricing for Logs at this volume] → one user's traffic is far below any free allowance PostHog offers. The owner confirms that when creating the project.
- [The release's deploy token may lack permission to use the destinations: it is made from the **Edit Cloudflare Workers** template] → the release's deploy step fails, and the live Worker stays as it was. The token then gains the Workers Observability permission, and the release is run again.
- [A changed or revoked PostHog token] → export stops, and Cloudflare's destination page shows `Error`. Requests are unaffected.

## Migration Plan

1. The owner creates the PostHog project and the two Cloudflare destinations (task 1.2).
2. The next release deploys `wrangler.toml` with the destinations.
3. Rolling back means removing `destinations` and releasing again. Cloudflare's own logs never stop.
