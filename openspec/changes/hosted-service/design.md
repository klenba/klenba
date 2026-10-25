# Design

## Context

The API already has what signup and quotas need: `POST /v1/admin/invites` creates a
one-time invite for a username, `PUT /v1/admin/users/{username}/quota` sets or clears the
quota, `GET /v1/admin/users` lists usage and quota, and an upload over the quota is
`over_quota` (507) while downloads work (docs/protocol.md, "Admin"). All of it needs the
admin token, `KLENBA_ADMIN_TOKEN`, which can also create and disable any user. Nothing
removes a user or their data. A namespace is a Durable Object on its own SQLite plus chunk
bytes in R2; the Accounts object holds users, devices and invites.

What a customer costs, from the owner's Cloudflare invoice for one account (243,000
revisions, 15.56 GB) and from `storage.rs`:

| Item | Amount |
|---|---|
| Durable Object rows written, new file of N chunks | 8 + 6N (14 for one chunk) |
| R2 Class A operations | 1 per uploaded chunk |
| Cost of a new one-chunk file | about $0.00002 |
| R2 storage | $0.015 per GB-month |
| Duration (long polls) | negligible: 2.25k of 400k GB-seconds |

The rates for rows written ($1.00 per million) and for the provider's fee are from memory
and reviews, and need checking on the provider's pages. A first upload of 100,000 files
costs about $1.85 once; steady use costs cents. Competitors (Filen, Proton, Sync.com,
Tresorit, Dropbox) sell for a quarter to a half of these plans' prices, and cheaper than
R2's list price for the storage alone; the plans are priced above them on purpose and
tried with a few paying users first.

## Goals / Non-Goals

**Goals:**
- A stranger pays and has a working account with no step by the operator.
- A lapse is read-only first and deleted later, by a written policy, with no deletion the
  operator cannot see afterwards.
- The Worker's rules, protocol (other than one admin route), format and tables stay as
  they are.

**Non-Goals:**
- A GUI, a cheaper storage backend, any website beyond the checkout and status pages.
- Metered billing: the plans are fixed.
- Refunds, invoices and tax: the merchant of record does them.

## Decisions

**D1. A merchant of record, Paddle.** The seller of record collects and remits GST and VAT
worldwide, which a solo seller in Australia would otherwise file for. Paddle had the
strongest failed-payment recovery of the three compared (Paddle, Lemon Squeezy, Polar),
which the lapse policy depends on; Lemon Squeezy is being folded into Stripe; Polar's
recovery is thin. The cost is a fee reported as 5% plus $0.50 per sale, which on $6 is
about 13%, and a vendor whose subscriber list is not the owner's to move.

**D2. Fixed monthly plans.** 100 GB at $6, 500 GB at $15, 1 TB at $27. A plan sets the
quota. Storage is the price floor (1 TB is $15.36 of R2), and the plans leave about $2 to
$5 a month after the fee and typical use. No 2 TB plan: at R2's price it would lose money
at any competitive price.

**D3. A separate billing Worker.** It is the only holder of the provider's webhook secret
and of an API credential, and it is the only public surface that can create users. It stays
apart from the API Worker so that a bug in it cannot change the API's routes, and the API
Worker has no billing code. It keeps one small record per subscription (the provider's
subscription ID, the username, the plan, the state and the lapse start) in its own
storage, and treats the provider as the truth: on each event it fetches the subscription's
current state, so a replayed or out-of-order event cannot move an account backwards.

**D4. Provisioning is the existing admin routes.** First payment: create the invite, set
the quota, show and email the code. The customer runs `klenba signup` as today. The quota
is set when the account exists, or on the invite if the API allows it (a task checks this;
if not, the billing Worker sets it when the account first shows in `GET /v1/admin/users`).

**D5. The lapse sets the quota to usage.** It uses the existing 507 path, so nothing
changes in the clients or the server. Usage is read from `GET /v1/admin/users`. The lapse
begins on cancellation or when the provider's retries end, not at the first failed charge.
Usage can still change by a delete (frees space) and then the customer could upload up to
the quota again; the billing Worker re-sets the quota to usage daily during a lapse.

**D6. Deletion needs a new admin route.** `DELETE /v1/admin/users/{username}` (and the two
commands) remove the user, devices, invites, the namespaces' rows and the chunk bytes. It
is written once in `klenba-rules` against the storage traits and run by the conformance
suites on SQLite and in the Worker, as every rule is. It refuses a user who is not
disabled, so the billing Worker's deletion is two calls: disable, then delete. Backups
taken before a deletion still hold the data until they age out; the docs and the terms say
so, and a task finds out how long they are kept.

**D7. The deletion job.** A daily cron on the billing Worker. For each lapsed account past
60 days it re-reads the provider's state, skips anything active, disables, deletes, and
appends a row to a log that is kept after the account (username, time, usage, plan). A
dry-run flag lists what it would do. A warning goes out at the lapse and again at 7 days
before; the job refuses to delete an account that was not sent the second one.

**D8. The checkout page is static.** It checks the username against the billing Worker,
shows the terms (D6, lost key), and opens Paddle's hosted checkout with the username as
custom data. The post-checkout page asks the billing Worker for the code by the checkout's
ID and shows it once.

## Risks / Trade-offs

- **The billing Worker holds an admin credential.** `KLENBA_ADMIN_TOKEN` can create users,
  change any quota, disable and (after this change) delete any user. A bug or leak in a
  public Worker is the most damaging failure in the system. Option: a second credential
  that can only create invites, set quotas and disable and delete users it is told about,
  with no user list. It costs a server change (a second token and a scope per route) and
  a rules test, and it removes none of the deletion power. Not decided.
- **Deletion cannot be undone.** The dry run, the second warning, the active-subscription
  check and the disable-first rule are the safeguards; a wrong clock or a wrong state from
  the provider is still enough to delete a paying customer's data. The job's first month
  should run in dry-run only.
- **The fixed fee on a cheap plan.** About 13% of $6 on monthly billing, about 6% on a
  yearly $60. Yearly billing helps and costs conversion.
- **Churn costs.** A customer who rewrites a million files a month costs about $18.50,
  more than the 100 GB plan. A fair-use allowance would cap it and adds a limit customers
  must understand. Not added until real use shows it.
- **Provider approval.** An end-to-end encrypted storage product may not be accepted, and
  terms for prices under $10 may differ. If refused, the choice reopens (D1).
- **Email.** Receipts come from the provider; the invite and the warnings need a sender
  the Worker can call.

## Open Questions

1. Paddle: will it approve this product, on what terms below $10, and what do payouts to
   an Australian bank cost (a SWIFT payout is reported at about $15 each)? The owner
   asks Paddle; D1 stands until the answer.
2. Does the billing Worker get `KLENBA_ADMIN_TOKEN` or the narrower credential above?
3. Monthly only, or monthly and yearly (and at what yearly price)?
4. Which email provider sends the invite and the warnings?
5. Is a fair-use allowance on file changes needed before launch?
6. How long are backups kept, and what do the terms promise about deleted data in them?
7. Where does the billing Worker live? A crate in this workspace (like `klenba-worker`)
   would put it under the pre-push hook's checks and the wasm32 build; a separate
   repository would keep its secrets and releases apart from the API's. Leaning to the
   workspace; not decided.
