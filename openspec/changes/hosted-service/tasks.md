# Tasks

## 1. A site Paddle can review

- [x] 1.1 Build the site in `site/` (plain HTML and CSS, no script): home, pricing, install, terms, privacy, refunds, contact, with a Cloudflare configuration that serves it at `klenba.app` and is deployed by the owner. Verify: every page answers 200 from a local server, every internal link resolves, and the install commands equal those in docs/client.md.
- [x] 1.2 Check the pages' claims against the docs and the plans (what the server can see, the recovery key, the lapse and deletion policy, the prices). Verify: each claim on the pricing, terms and privacy pages is traced to docs/format.md, docs/client.md or this change's specs in a note in the commit.
- [ ] 1.3 Owner: set up `support@klenba.app` (Cloudflare Email Routing), deploy `site/`, and read terms, privacy and refunds, having them checked by someone qualified. Verify: the owner can open `https://klenba.app`, and mail to the address arrives.

## 2. Decisions the build depends on

- [ ] 2.1 Ask Paddle about approval of an end-to-end encrypted storage product, terms for prices under $10 and payout fees to an Australian bank; record the answers under Open Questions 1 in design.md and, if Paddle refuses, stop and reopen D1. Verify: design.md holds the answers, dated.

## 3. Delete a user and their data

- [x] 3.1 Add delete-user to `klenba-rules` against the storage traits, removing the user, devices, invites, namespace rows and chunk records, and refusing a user who is not disabled. Verify: conformance cases for the three `server-admin` scenarios pass on SQLite.
- [x] 3.2 Implement it in `klenba-worker` (Accounts and namespace objects, R2 chunk bytes) and register the cases in `conformance.rs` and `tests/workerd.rs`. Verify: `cargo test -p klenba-worker -- --ignored` passes, including "both servers leave nothing behind".
- [x] 3.3 Add `DELETE /v1/admin/users/{username}` to the Worker's admin routes (the home server has CLI admin commands only, no admin routes), `klenba-server admin delete` and `klenba admin delete`. Verify: a Worker test goes through the route with the deletion token, the home server's end-to-end test deletes with its chunk files, and the CLI tests pass.
- [x] 3.4 Add the provisioning and deletion tokens to the Worker's front door: each admin route names the scope it needs, the admin token keeps all of them, and an unset token allows nothing. Verify: unit tests for the scope table and a Worker test of each token against each route group pass (the home server has no admin routes, so its API conformance suite is not involved).
- [x] 3.5 Document the route, the commands and the scoped tokens in docs/protocol.md and docs/server.md (docs/client.md shows no admin commands), including that earlier backups keep the data. Verify: `cargo test --workspace` (the doc tests) passes.

## 4. The billing Worker: a payment makes an account

- [x] 4.1 Create the `klenba-billing-web` crate (D11), the public Worker, holding the provisioning token only, with its own `wrangler.toml` (no `[env.*]` that inherits `routes`) and its storage for subscription records. Verify: it builds for wasm32 and answers a health request under Miniflare. (The D1 database is created by the owner at deploy: see the crate's wrangler.toml.)
- [ ] 4.2 Verify Paddle's webhook signature and reject anything else. Verify: tests with a valid signature, a wrong one and none; a rejected request leaves no record.
- [ ] 4.3 On a first payment, create the invite for the chosen username with the plan's quota (`quota_bytes` on the invite), once per payment however often the event repeats. Verify: tests for the paid, replayed and username-taken-after-payment scenarios (the last refunds).
- [ ] 4.4 Fetch the subscription's current state from Paddle on each event and apply that, so order does not matter. Verify: a test delivering cancel before payment ends cancelled.
- [ ] 4.5 Create the six Paddle products (three plans, monthly and yearly). Change of plan, in either billing period, sets the new quota; a yearly cancellation keeps the quota until the term ends. Verify: Paddle sandbox lists six prices, and tests cover upgrade, a downgrade below usage and a yearly cancellation in month 3. The downgrade test also shows that downloads work and uploads give `over_quota`, against a real server.
- [ ] 4.6 Keep the webhook secret and the provisioning token out of responses and logs. Verify: a test that forces an API failure and searches the log for both secrets.
- [ ] 4.7 Return to a lapsed account (D14): issue an 8-character code to the address on file for a lapsed, undeleted account and answer identically for any other username; check the code (15 minutes, 5 tries, limits per username and per address); and on the new subscription's first payment attach it to the existing account, clearing the lapse, setting the plan's quota and replacing the address, with no invite. The deletion pass re-reads the account's record just before it disables the user. Verify: tests for the six scenarios of "A lapsed customer can return to their account", including a return racing a deletion pass and the identical answers. (The code rules are written and tested against fakes and D1 in `klenba-billing::returning`: issue, limits, tries, expiry, the token, and migration `0002_return_codes.sql`. The deletion pass re-reads the record before it disables a user and skips one that has returned, tested with a return landing during the pass. Still to do: the public endpoints and attaching the account on the first payment.)

## 5. The lapse

- [ ] 5.1 Start a lapse on cancellation or when Paddle's retries end, not on the first failed charge; set the quota to zero and record the start. Verify: tests for cancelled, still-retrying and retries-ended. (Rules written and tested against fakes in `klenba-billing`; the Worker wiring is still to do.)
- [ ] 5.2 A daily pass puts a lapsed account's quota back to zero and keeps its usage for the log, and a successful payment restores the plan's quota and clears the lapse. Verify: tests for deleting files during a lapse and for paying on day 20. (Rules written and tested against fakes in `klenba-billing`; the Worker wiring is still to do.)
- [ ] 5.3 Set up the Email Service sending domain (SPF, DKIM) and send a test to Gmail, Outlook and a self-hosted mailbox; if any lands in spam or is refused, reopen D9. Then send the lapse email with the deletion date and how to return to the account (D14, with support as the fallback), and the second warning 7 days before deletion, which names the same path. Verify: tests with a fake sender for both emails and for one email per event. (The emails are written and tested in `klenba-billing::mail`, plain text, checked against the terms; the lapse notice and the last reminder name the returning path at `klenba.app/pricing` and keep support for a code that does not arrive. Sending and the delivery tests are still to do.)

## 6. Deletion

- [ ] 6.1 The daily deletion pass, in the `klenba-billing-cron` crate (its own Worker) with no public route and the deletion token only (a test shows the public Worker's credential is refused by the delete route): for each account lapsed 60 days, re-read Paddle's state, skip active subscriptions and accounts not sent the second warning, disable, delete, and append to a log that outlives the account. Verify: tests for the four deletion scenarios against a real server. (The rules are tested in `klenba-billing`, and the Worker `klenba-billing-cron` runs them daily, with no way in and a dry run by default. Still to do: the Paddle client, so that the provider can be re-read.)
- [ ] 6.2 A dry-run mode that lists and deletes nothing, and runs alone for the first month after launch. Verify: a test that dry-run on a past-due account leaves the account and the log unchanged; the deployment setting is documented. (Dry run is the Worker's default and is tested under Miniflare; the deployment setting is still to be documented in the runbook, 8.1.)

## 7. Pages

- [ ] 7.1 The checkout page (its terms promise deletion from backups within 14 days, D10): choose a plan, a billing period and a username, check the username, show the lost-key and lapse terms before payment, open Paddle's checkout. Verify: a page test (or manual check against Paddle's sandbox) shows the terms above the pay button and a taken username blocks payment.
- [ ] 7.2 The post-checkout page shows the invite code once, and the status page says what is being deployed. Verify: the sandbox purchase ends on a page with a code that `klenba signup` accepts.
- [ ] 7.3 The returning path on the checkout page: "I'm returning" (the page keeps those words and lives at `klenba.app/pricing`, which the emails name), the username, the code, then Paddle's checkout for the existing account; the same words for every username. Verify: a page test or a sandbox run through a lapsed account that ends with uploads working.

## 8. Operation and the first customers

- [ ] 8.1 Write the operator's runbook: Paddle account and secrets, deploying the billing Workers (the owner deploys), reading the deletion log, what to do when a webhook fails, and, after any restore from a backup, deleting again every account in the deletion log. Verify: the runbook covers each, and a restore test shows a logged deletion is repeated. Verify: docs/server.md or a new doc covers each, and the doc tests pass. (Started in docs/hosted-service.md: what runs where, one-time setup, the dry run, the deletion log and the restore step. Paddle, webhook failures and the 8.3 threshold wait for the sandbox.)
- [ ] 8.2 With Paddle's sandbox, buy a plan, use the account, cancel, and watch the lapse and a dry-run deletion through to the end. Verify: each step's result is written in the change before the live launch.
- [ ] 8.3 Find out how to read each account's monthly file changes (Cloudflare metrics or the Worker's logs in PostHog), write the number at which the owner steps in (email the customer, then disable under the terms) in the runbook, and check it against a test account before launch. Verify: the runbook names the source and the threshold, and a test account's figure matches what it did.
- [ ] 8.4 Launch to a few paying users and record what a customer cost in a month against the design's numbers. Verify: the Cloudflare invoice figures are in design.md beside the estimates.
