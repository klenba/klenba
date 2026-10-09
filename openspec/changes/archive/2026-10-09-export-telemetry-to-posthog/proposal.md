# Proposal

Status: ready-for-agent

## Why

The owner wants APM for the Worker: request rates, latency per route over time, and error rates, with somewhere to watch them. `observe-the-worker` keeps raw logs and per-request traces in Cloudflare for 7 days. Its dashboard finds one request well, but it isn't built for watching trends, and that change deliberately sent nothing outside Cloudflare. The owner chose PostHog.

## What Changes

- **The Worker's logs are exported to the owner's PostHog project.** Cloudflare exports them over OpenTelemetry to a destination in the Cloudflare dashboard (`posthog-logs`). That includes the Worker's request line (`route`, `method`, `status`, `ms`), which is what latency and error charts per route are built from. Cloudflare keeps its own copy as before.
- **Traces are tried.** PostHog documents an OpenTelemetry traces endpoint (`/i/v1/traces`), but Cloudflare's PostHog guide says PostHog doesn't accept traces. A second destination (`posthog-traces`) is set up and checked. If Cloudflare can't deliver to it, it is removed, and the export stays logs only.
- **No secret reaches PostHog.** Cloudflare's own per-request logs hold full URLs, and an invite code travels in a path (`/v1/invites/{code}`). The owner checks what PostHog receives for an invite lookup. If a code arrives, Cloudflare's per-request logs are turned off, and the Worker's request line, which holds no paths, carries the data the charts need.
- **APM in PostHog.** The owner checks that PostHog can chart, per route over time: request count, `ms` at p50 and p95, and the share of 5xx answers. If it can't, that is recorded, and a next change has the Worker send its request line to PostHog as events, which PostHog's Trends can chart. Another provider is considered only if that fails too.
- **Docs:** `docs/server.md` says that logs go to PostHog as well as Cloudflare, what they hold, and how to set the destinations up.
- **Not here:**
  - the client: no telemetry from users' computers;
  - the `cloudtest` deployment, whose throwaway traffic would only add noise;
  - alerting, until the charts exist;
  - Cloudflare's infrastructure metrics, which can't be exported.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`: a server on Cloudflare also exports its logs, and its traces where the provider accepts them, to the owner's PostHog project, never with credentials or invite codes.

## Impact

- `crates/klenba-worker/wrangler.toml`: `destinations` under `[observability.logs]` and `[observability.traces]` for the production Worker only.
- `docs/server.md`: "Watch it on Cloudflare" becomes logs in Cloudflare and PostHog. `docs/release-setup.md` gains the destinations.
- The owner's accounts:
  - a PostHog project, in the US or EU region;
  - two destinations in Cloudflare's Observability settings holding its project token. The token never goes in the repository.
- Telemetry leaves Cloudflare for PostHog: request metadata, Cloudflare's address and location fields, and SQL statement text without values. File names, contents and keys never do, because they travel encrypted inside request bodies.
- The change ships with the next release, since a tag is the deploy.

## Comments

- 2026-10-09: The owner created the PostHog project and the destinations `posthog-logs` and `posthog-traces`, each with `Authorization: Bearer <project token>` (task 1.2). The fallback for the APM check changed from another provider to events sent by the Worker (design D5), because PostHog's guidance puts percentiles on traces and metrics, not logs.
- 2026-10-09: Released as v0.1.2 (Worker version `540c5796`). The deploy accepted both destinations with CI's existing token. Both deliver: PostHog holds the Worker's logs and traces under the service `klenba`, a few minutes behind (task 2.1).
- 2026-10-09: The invite check (task 2.2), done by an agent through the PostHog connector, with two made-up codes against production. `/v1/invites/9a38f3f6d9cd68ce84ace8631d06b042`, shaped like a real code (32 hex characters), arrived as `/v1/invites/REDACTED`, in the log line's text and in `url.path` and `url.full`. `/v1/invites/zq0c82830ebd28`, not hex, arrived whole. So Cloudflare redacts segments that look like IDs (invite codes, folder and chunk IDs), not every segment: a username in an admin command's path (`/v1/admin/users/<name>/…`) or a mistyped code would arrive whole. The logs and spans also carry each request's user agent, approximate location (city) and network (ASN), and no client IP address was among their attributes.
- 2026-10-09: The APM check (task 2.4) works from the logs. The request line's JSON can be read in SQL (`JSONExtractString(body, 'route')`, `JSONExtractInt(body, 'ms')`), and quantiles over it chart per route. The dashboard "Klenba Worker APM" (https://eu.posthog.com/project/299337/dashboard/1009239) has a 7-day table per route (requests, p50, p95, share of 5xx), and hourly charts of p95 per route (log scale, since `wait` holds about 50 s by design), requests per route, and share of 5xx per route. The traces add little for this: span names are only the method (`GET`, `POST`), with Durable Object calls and SQL beneath them, so they don't group by route. They stay as they deliver (D3), for following one slow request. The fallback (events from the Worker) isn't needed.
- 2026-10-09: Task 2.3. `posthog-traces` delivers, so it stays. The owner kept `invocation_logs = true`: the made-up code that arrived whole wasn't shaped like a real one, real codes and IDs arrive redacted, and what arrives whole is a username from the owner's own admin commands. `docs/server.md` now says that Cloudflare redacts ID-like parts of addresses rather than keeping them, and that the logs carry each client's user agent and city.
