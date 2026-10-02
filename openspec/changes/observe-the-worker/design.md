# Design

## Context

- **Logging today** (`crates/klenba-worker/src/logging.rs`): the rules' `tracing` lines go to the Worker's console as text, with errors and warnings on their own streams. `wire::internal` logs what went wrong before answering 500. The scheduled handler logs each backup. Nothing is kept: `wrangler.toml` has no `[observability]`, so these lines exist only while `wrangler tail` is running.
- **Requests** enter `fetch` in `lib.rs`. It works out the target, reads the body whole (unless the request is an upload), and refuses an oversized or unreadable body before `front::Front::answer` routes the request with `front::route`. Test builds add test routes. `/__test/<instance>/…` reaches the front door too, and the other test routes do not.
- **Cloudflare's Workers Observability** (wrangler 4.145.0, pinned) takes `[observability]` with `logs` and `traces`:
  - Logs keep every console line, and parse a line that is a JSON object into fields to filter and group by. Each request also gets an invocation log, with its URL, outcome, and CPU and wall time.
  - Traces record each request, and its subrequests to Durable Objects and R2, without code changes.
  - Both are kept 7 days on Workers Paid. They can be forwarded over OTLP with `destinations`, and that is not wanted here.
- **The clock in a Worker** moves only when the Worker waits on I/O (`Date::now`). A duration measured inside it covers the time spent waiting on objects and R2, and leaves out pure computation.

## Goals / Non-Goals

**Goals:**
- Requests can be grouped and compared by route without reading URLs.
- No dependency is added, and the code that serves requests still cannot panic.

**Non-Goals:**
- Logging inside the Durable Objects per call. Traces already show each call's duration.
- Changing the text format of the existing `tracing` lines.
- Log levels or sampling settings. Everything is kept at one user's traffic.

## Decisions

### D1. Cloudflare's own logs and traces, turned on in `wrangler.toml`

```toml
[observability]
enabled = true
[observability.logs]
enabled = true
invocation_logs = true
[observability.traces]
enabled = true
```

The same goes under `[env.cloudtest]`, written out rather than relying on inheritance, as `routes` is. There is no `head_sampling_rate`, which defaults to every request, and no `destinations`.

- *Instead:* OpenTelemetry in the Worker (`tracing-opentelemetry` with an exporter). That adds crates, a secret and an outside service, and still can't see Cloudflare's own time inside object and R2 calls, which traces can. It was ruled out by the owner's choice to keep everything in Cloudflare.

### D2. The route's name, not its path

`front::Route` gets `name(&self) -> &'static str`: a fixed snake_case name per variant, such as `commit`, `download`, `admin_quota` or `not_found`. It ignores the variant's fields. The line can't carry an invite code, a username or an ID because a `&'static str` can't hold one, so no scrubbing is needed.

- *Instead:* the path with its IDs replaced, such as `/v1/namespaces/:ns/commit`. That duplicates `front::route`'s table as patterns that can drift from it, and a missed segment leaks.

### D3. One JSON line, written by `fetch`

`fetch` keeps its current body as an inner function, and wraps it:
1. it takes `Date::now()` and, for a front-door target, the route's name and method, before reading the body;
2. it awaits the inner answer;
3. it calls `logging::request(name, method, status, ms)`, which writes `{"route":…,"method":…,"status":…,"ms":…}` with `console_log!` through `serde_json`.

The status is the response's. An `Err` from the inner function, which workerd turns into a 500, is logged as 500. Because the route is worked out before the body is read, refusals before routing are logged under their route (the spec's scenario). Test-only targets that don't reach the front door are not logged.

The JSON line is built by a plain function (`request_line`), so native unit tests can check it.

- *Instead:* `tracing::info!` with fields. The Worker's `fmt` subscriber writes `key=value` text, which the dashboard keeps as a message and can't group by. A JSON subscriber would need `tracing-subscriber`'s `json` feature and would change every existing line.
- *Instead:* logging inside `Front::answer`. That misses the refusals in `fetch` before it.

### D4. Invocation logs and traces keep the URL

Cloudflare's invocation logs and traces record each request's URL, so the dashboard holds paths with namespace IDs. An invite code appears for `GET /v1/invites/<code>`, and a username for the admin routes that name a user. The data is kept 7 days and is visible only in the owner's account. Cloudflare already sees these URLs in transit, because it terminates TLS. Invite codes are single use and expire. File names, contents and keys are never in a URL, because they are encrypted inside bodies.

D2 keeps the request line clean anyway, because that line is what gets grouped, kept and possibly forwarded someday.

- *Instead:* `invocation_logs = false`. That loses the outcome and CPU time of requests that throw before the line is written, and the traces still record the URL.

## Risks / Trade-offs

- [Durations leave out pure computation (Context)] → They cover the waits on objects and R2, which is where time goes. Each invocation log has the request's CPU time.
- [A route added without a name] → `name` is an exhaustive `match`, so a new variant doesn't compile until it has one. A test checks the names are distinct.
- [Cost] → Logs and traces count as events against the Workers Paid allowance. A few thousand requests a day is far below it. A sampling rate is one line if that ever changes.
- [A deploy is needed to see any of it] → Deploys are the owner's (CLAUDE.md). Until the owner deploys, nothing changes on `api.klenba.app`.

## Migration Plan

Add the code and `wrangler.toml` change, then CI. The owner deploys with `npx wrangler deploy`, makes a sync request, and finds its request line and trace in the dashboard. To roll back, remove `[observability]` and deploy again. Nothing is stored that the Worker reads back.
