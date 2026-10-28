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

**D2. Fixed plans, monthly or yearly.** Monthly: 100 GB at $6, 500 GB at $15, 1 TB at $27. Yearly is ten times monthly (two months free): $60, $150, $270, which cuts the fixed $0.50 fee from about 8% of a $6 payment to under 1% of $60. A plan sets the
quota. Storage is the price floor (1 TB is $15.36 of R2), and the plans leave about $2 to
$5 a month after the fee and typical use. No 2 TB plan: at R2's price it would lose money
at any competitive price.

**D3. A separate billing Worker.** It holds the provider's webhook secret
and a provisioning token (D8), and it is the only public surface that can create users. It stays
apart from the API Worker so that a bug in it cannot change the API's routes, and the API
Worker has no billing code. It keeps one small record per subscription (the provider's
subscription ID, the username, the plan, the state and the lapse start) in its own
storage, and treats the provider as the truth: on each event it fetches the subscription's
current state, so a replayed or out-of-order event cannot move an account backwards.

**D4. Provisioning is the existing admin routes, and the invite carries the quota.** First
payment: create the invite with the plan's quota, show and email the code. The customer
runs `klenba signup` as today, and the account is created with that quota. A quota cannot
be set on a user who does not exist yet (`PUT .../quota` is `not_found` for an invite), so
without this an account would have no quota until the billing Worker next set one, which
is unlimited storage for up to a day. `POST /v1/admin/invites` takes an optional
`quota_bytes` for it. The daily pass still sets the quota of any account that differs.

**D5. The lapse sets the quota to zero.** It uses the existing 507 path, so nothing
changes in the clients or the server: every upload is `over_quota` and downloads work (an
API conformance case shows this on both servers). The lapse begins on cancellation or when
the provider's retries end, not at the first failed charge. The quota is zero rather than
the account's usage because a quota at usage lets a customer who deletes files upload as
much again until the next daily pass, against the terms' "you cannot upload". Usage is
still read from `GET /v1/admin/users` each day and kept in the subscription's record, for
the deletion log: the deletion job's credential cannot read it. A lapsed account's
`klenba status` shows a quota of zero.

**D6. Deletion needs a new admin route.** `DELETE /v1/admin/users/{username}` (and the two
commands) remove the user, devices, invites, the namespaces' rows and the chunk bytes. It
is written once in `klenba-rules` against the storage traits and run by the conformance
suites on SQLite and in the Worker, as every rule is. It refuses a user who is not
disabled, so the billing Worker's deletion is two calls: disable, then delete. Backups
taken before a deletion still hold the data until they age out; the docs and the terms say
so, and a task finds out how long they are kept.

**D7. The deletion job.** A daily cron in its own Worker with no public route (D8). For each lapsed account past
60 days it re-reads the provider's state, skips anything active, disables, deletes, and
appends a row to a log that is kept after the account (username, time, usage, plan). A
dry-run flag lists what it would do. A warning goes out at the lapse and again at 7 days
before; the job refuses to delete an account that was not sent the second one.

**D8. Two credentials, split by exposure.** The public webhook Worker holds a provisioning token (create invites, set quotas, list usage). The deletion job is a Worker with no public routes, run by a daily cron, and holds a deletion token (disable, delete). Neither can do the other's work, so a bug in the public Worker can give away accounts or quotas but cannot delete data. The admin token stays with the owner and is held by neither. The cost is a server change (two more secrets and a scope per admin route, with a rules test for each) and one more secret to keep.

**D9. Email by Cloudflare Email Service.** The invite and the lapse warnings are sent from the Workers through the Email Service binding (Workers Paid plan: 3,000 messages a month included, then $0.35 per 1,000), so there is no further vendor or secret. Its documentation does not say it is out of beta, so a task proves delivery to real mailboxes before launch, and the post-checkout page shows the invite code as well. The deletion pass already refuses an account whose second warning is not recorded as sent, so a failing sender stops deletions, not just emails.

**D10. Deleted data and backups.** The terms promise that a deleted account's data is gone from live storage at once and from backups within 14 days. The Worker keeps the newest 7 backups and takes one daily (`backup.rs`), so the rows leave backups in about 7 days; 14 leaves room for a failed prune. What lingers is ciphertext the operator cannot read. After any restore from a backup, the deletion log is applied again, so no deleted customer comes back.

**D11. The billing Workers are crates in this workspace, deployed by hand.** `klenba-billing-web` (public) and `klenba-billing-cron` (deletion), over the shared rules and adapters in `klenba-billing`, sit under the pre-push hook, the wasm32 checks and `cargo deny`, and use the admin routes' types from `klenba-protocol`. Their secrets are Cloudflare secrets on each Worker. A client release tag does not deploy them: the owner deploys each with `npx wrangler deploy` from its crate, so a client release cannot change who is charged or deleted. The public Worker is served at `pay.klenba.app`. Each `wrangler.toml` keeps `routes` explicit and has no `[env.*]` that inherits them.

**D12. The checkout page is static.** It checks the username against the billing Worker,
shows the terms (D6, lost key), and opens Paddle's hosted checkout with the username as
custom data. The post-checkout page asks the billing Worker for the code by the checkout's
ID and shows it once.

The username check asks the records first (every customer who has paid holds a name) and then
the server's users, and it is a courtesy: a name taken in the minutes after is the case D15
handles. It tells anyone whether a name is in use, which the checkout needs; it is not rate
limited at launch. The transaction's ID reaches the post-checkout page in the address's
fragment and the Worker in a request body, so no server's address log has it, and the answers
are `no-store`. Both pages are unlinked and `noindex` until launch, and carry the sandbox
token and prices, which change with the Worker's settings when the service goes live.

## Risks / Trade-offs

- **The billing service holds credentials.** The provisioning token in the public Worker can create accounts and set quotas, so a leak gives away free storage (bounded by the quotas it sets, and visible in usage) but deletes nothing. The deletion token sits in a Worker with no public route, so reaching it takes a flaw in Cloudflare's cron path or the owner's deploy, not a request. The admin token is in neither.
- **Deletion cannot be undone.** The dry run, the second warning, the active-subscription
  check and the disable-first rule are the safeguards; a wrong clock or a wrong state from
  the provider is still enough to delete a paying customer's data. The job's first month
  should run in dry-run only.
- **The fixed fee on a cheap plan.** About 13% of $6 on monthly billing, about 6% on a
  yearly $60. Yearly is offered; it costs a refund path for customers who leave early, and the lapse of a yearly customer starts when the paid term ends.
- **Churn costs.** A customer who rewrites a million files a month costs about $18.50,
  more than the 100 GB plan. No allowance at launch: a limit is a counter, an error and a number customers rely on, for a risk not yet sized. Instead each account's monthly file changes are watched (task 8.3), with a threshold to step in. A fair-use allowance would cap it and adds a limit customers
  must understand. Not added until real use shows it.
- **Provider approval.** An end-to-end encrypted storage product may not be accepted, and
  terms for prices under $10 may differ. If refused, the choice reopens (D1).
- **Email.** Receipts come from the provider; the invite and the warnings need a sender
  the Worker can call.

## Open Questions

1. Paddle: will it approve this product, on what terms below $10, and what do payouts to
   an Australian bank cost (a SWIFT payout is reported at about $15 each)? The owner
   asks Paddle; D1 stands until the answer.

Researched on Paddle's pages on 2026-10-26, before the demo (their wording, not a decision):
the fee is 5% + 50¢ per checkout transaction, and "if you're selling product with under 10$
value you can contact us for bespoke pricing", so the $6 plan is worth asking about;
payout fees and thresholds are not on the pricing page. File storage, hosting and
encryption are not on its list of prohibited products (VPNs and proxies are *restricted*),
so approval is Paddle's judgment of a product it does not name. A domain is rejected for
a product outside its acceptable use policy, a domain flagged high risk, or no reply to a
request for information; it must show a product description, pricing, key features, and
terms, refund and privacy pages reachable by navigation, with the seller's name (legal
name for a sole proprietor) in the terms, over HTTPS. A refund window is the seller's, 14
to 90 days, and "no refunds" is rejected.

Decided with the owner while writing this change: the credential split (D8), monthly and
yearly plans (D2), email by Cloudflare (D9), no fair-use allowance at launch with monitoring
in its place (task 8.3), the 14-day backup promise (D10) and the crate layout (D11).

**D13. A product site, first.** The merchant of record reviews the seller's site (what the
product is, its pricing, terms, privacy and refund policies, contact) before it approves
the product, so the site is the first task group. It is plain HTML and CSS in `site/`,
served by a Cloudflare Worker with static assets at `klenba.app` and deployed by the
owner, and needs no script until the checkout page. What it says about privacy is limited
to the format's threat model: the operator sees storage used, counts, approximate sizes,
tree shape and when devices sync, and cannot see contents, names or keys. The legal pages
are drafts from the decisions in this change; they need a qualified reader before
launch, and Australian consumer law gives customers guarantees the terms cannot exclude.

**D14. A lapsed customer returns with a code.** A cancelled Paddle subscription cannot be
reopened, and a new checkout for the same username would fail because the account exists.
So the checkout has a second path, "I'm returning", for an account that is lapsed and not
yet deleted. After the deletion the name is free, and the ordinary checkout makes a new
account.

- **Proof.** The visitor enters the username. If the account is lapsed, a one-time code of
  8 characters goes to the address on its old subscription. The answer is the same whether
  the account is lapsed, active or unknown ("if this account can be returned to, a code was
  sent"), so the page does not tell who has lapsed. The code lasts 15 minutes and allows 5
  tries; codes are limited per username and per address.
- **Why a proof at all.** Without one, anyone could attach their own address to another
  customer's lapsed account and become the contact for its deletion warnings. They would
  gain no access to files, which stay encrypted, but the owner of the account would not be
  warned. The code shows control of the address already on file.
- **After the code.** The page opens Paddle's checkout with the username and a token for the
  verified code as custom data. When the new subscription's first payment arrives, the
  billing Worker attaches it to the existing account: the old record is closed, the new one
  takes the username, the lapse and the warnings are cleared, the plan's quota is set (the
  user exists, so `set_quota` works), no invite is made, and the new subscription's address
  replaces the old.
- **Against the deletion pass.** The deletion pass re-reads the account's record just before
  it disables the user, so a return that lands during a pass is not undone by it.
- **Numbers.** A code is 8 symbols from 32 that are not mistaken for each other (no `0`,
  `O`, `1`, `I`): 40 bits, entered in any case and with spaces or hyphens. A username gets 3
  codes an hour and an address 5, counted for every username that is shaped like one, so
  the limit says nothing about which accounts exist. Asking again replaces the code and
  renews its tries. Entering the code right gives a token (130 bits) that the checkout
  carries for a day: the checkout can stay open, and the first payment's event can come
  after it. The handler checks the token without using it up, attaches the account, and
  only then spends it, so an event that fails half way can be handled again. The codes are
  kept in the clear in D1, as a code that works for 15 minutes with 5 tries; hashing them
  is an option that costs one more dependency and protects little against a read of D1,
  where the address on file is also in the clear.
- **Risk.** Whoever controls the old address can keep a lapsed account alive, at their own
  expense. That harms nobody. The lapse email names this path, with support as a fallback.

**D15. A name taken after payment is chosen again, not refunded.** The checkout checks the
name before any payment, but two customers can pick the same name within minutes of each
other. When the invite then finds the name taken, the payment stands (the customer wants
storage, and a refund is an API call and a lost sale) and the customer chooses another name.

- **Where it is kept.** A row per paid subscription that has no account yet (the subscription,
  the address, a random token of 130 bits, whether the email was sent), in its own table: the
  record's username is unique, and this payment has none yet.
- **How they are told.** The page they return to asks the billing Worker by the checkout's ID
  and is told the name was taken; an email carries a link with the token in its fragment
  (`/choose-name#<token>`), so the token is not sent to a server or a log by the page that
  holds it. The email is the durable route for a customer who closed the tab.
- **How they choose.** The token and the new name go to the billing Worker. A wrong token is
  refused. A free name runs the ordinary first-payment steps with that name instead of the
  one in the checkout's custom data (the same claim, invite and mail, so a repeated choice
  makes one invite), and the row is cleared. A taken name is said so and may be tried again.
- **No expiry at launch.** The customer has paid, so the row is kept until a name is chosen
  and the email names support as the fallback. A paid account stuck without a name is a
  support task, visible in the table; the monitoring in task 8.3 can count them.
