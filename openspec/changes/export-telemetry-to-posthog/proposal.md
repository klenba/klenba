# Proposal

Status: ready-for-human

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
