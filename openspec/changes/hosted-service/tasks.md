# Tasks

## 1. Decisions the build depends on

- [ ] 1.1 Ask Paddle about approval of an end-to-end encrypted storage product, terms for prices under $10 and payout fees to an Australian bank; record the answers under Open Questions 1 in design.md and, if Paddle refuses, stop and reopen D1. Verify: design.md holds the answers, dated.
- [ ] 1.2 Decide Open Questions 2 to 7 with the owner (credential, yearly price, email provider, fair-use, backup retention, where the billing Worker lives) and move each to Decisions in design.md. Verify: Open Questions in design.md is empty and the proposal's Impact matches.

## 2. Delete a user and their data

- [ ] 2.1 Add delete-user to `klenba-rules` against the storage traits, removing the user, devices, invites, namespace rows and chunk records, and refusing a user who is not disabled. Verify: conformance cases for the three `server-admin` scenarios pass on SQLite.
- [ ] 2.2 Implement it in `klenba-worker` (Accounts and namespace objects, R2 chunk bytes) and register the cases in `conformance.rs` and `tests/workerd.rs`. Verify: `cargo test -p klenba-worker -- --ignored` passes, including "both servers leave nothing behind".
- [ ] 2.3 Add `DELETE /v1/admin/users/{username}` to the home server's and the Worker's admin routes, `klenba-server admin delete` and `klenba admin delete`. Verify: `klenba-api-conformance` has a case run against both servers, and the CLI tests pass.
- [ ] 2.4 Document the route and the commands in docs/protocol.md, docs/server.md and docs/client.md, including that earlier backups keep the data. Verify: `cargo test --workspace` (the doc tests) passes.

## 3. The billing Worker: a payment makes an account

- [ ] 3.1 Create the billing Worker with its own `wrangler.toml` (no `[env.*]` that inherits `routes`) and its storage for subscription records. Verify: it builds for wasm32 and answers a health request under Miniflare.
- [ ] 3.2 Verify Paddle's webhook signature and reject anything else. Verify: tests with a valid signature, a wrong one and none; a rejected request leaves no record.
- [ ] 3.3 On a first payment, create the invite for the chosen username and set the plan's quota, once per payment however often the event repeats. Verify: tests for the paid, replayed and username-taken-after-payment scenarios (the last refunds).
- [ ] 3.4 Fetch the subscription's current state from Paddle on each event and apply that, so order does not matter. Verify: a test delivering cancel before payment ends cancelled.
- [ ] 3.5 Change of plan sets the new quota. Verify: upgrade and downgrade-below-usage tests, the second showing downloads work and `over_quota` on upload against a real server.
- [ ] 3.6 Keep the webhook secret and the API credential out of responses and logs. Verify: a test that forces an API failure and searches the log for both secrets.

## 4. The lapse

- [ ] 4.1 Start a lapse on cancellation or when Paddle's retries end, not on the first failed charge; set the quota to usage and record the start. Verify: tests for cancelled, still-retrying and retries-ended.
- [ ] 4.2 A daily pass re-sets the quota to usage during a lapse, and a successful payment restores the plan's quota and clears the lapse. Verify: tests for delete-then-upload during a lapse and for paying on day 20.
- [ ] 4.3 Send the lapse email with the deletion date and the second warning 7 days before deletion. Verify: tests with a fake sender for both emails and for one email per event.

## 5. Deletion

- [ ] 5.1 The daily deletion pass: for each account lapsed 60 days, re-read Paddle's state, skip active subscriptions and accounts not sent the second warning, disable, delete, and append to a log that outlives the account. Verify: tests for the four deletion scenarios against a real server.
- [ ] 5.2 A dry-run mode that lists and deletes nothing, and runs alone for the first month after launch. Verify: a test that dry-run on a past-due account leaves the account and the log unchanged; the deployment setting is documented.

## 6. Pages

- [ ] 6.1 The checkout page: choose a plan and username, check the username, show the lost-key and lapse terms before payment, open Paddle's checkout. Verify: a page test (or manual check against Paddle's sandbox) shows the terms above the pay button and a taken username blocks payment.
- [ ] 6.2 The post-checkout page shows the invite code once, and the status page says what is being deployed. Verify: the sandbox purchase ends on a page with a code that `klenba signup` accepts.

## 7. Operation and the first customers

- [ ] 7.1 Write the operator's runbook: Paddle account and secrets, deploying the billing Worker (the owner deploys), reading the deletion log, and what to do when a webhook fails. Verify: docs/server.md or a new doc covers each, and the doc tests pass.
- [ ] 7.2 With Paddle's sandbox, buy a plan, use the account, cancel, and watch the lapse and a dry-run deletion through to the end. Verify: each step's result is written in the change before the live launch.
- [ ] 7.3 Launch to a few paying users and record what a customer cost in a month against the design's numbers. Verify: the Cloudflare invoice figures are in design.md beside the estimates.
