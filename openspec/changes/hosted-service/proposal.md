Status: needs-info

# Proposal

## Why

klenba runs at api.klenba.app for its owner. The owner wants to offer it as a paid service
to terminal users, with no step the owner does by hand: a stranger picks a plan, pays, gets
an account and, if they stop paying, is wound down by policy. Today the only way in is an
invite an admin creates and a quota an admin sets, and no admin route removes a user's
data. The Worker's rules need no change for signup and quotas; what is missing is the
billing around them, and a way to delete a lapsed customer's data.

The owner's own account, measured on the Cloudflare invoice, shows what a customer costs:
about 14 Durable Object rows written and one R2 write per new one-chunk file, about
$0.00002, and R2 storage at $0.015 per GB-month. Storage sets the floor for the price, and
the fixed fee per payment is large against a $6 plan.

## What Changes

- A **billing Worker**, deployed apart from the API, that receives Paddle's signed webhooks
  and calls the API's existing admin routes: it creates the invite when a subscription
  starts and sets the quota for the plan.
- A **product site** (static, at `klenba.app`): what klenba is, the plans, how to install it, and its terms, privacy and refund pages. The merchant of record reviews it before approving the product, so it comes first.
- A **checkout page** (static) where the customer picks a plan and a username, and a
  **post-checkout page** that shows the invite code; the code is also emailed.
- Plans: 100 GB at $6, 500 GB at $15 and 1 TB at $27 a month. Premium pricing, tried with a
  few paying users first.
- A **lapse policy**: when a subscription fails or is cancelled, the quota becomes zero, so
  they can still download and cannot upload, however much they delete (the existing
  `over_quota` answer); they are warned by email; after 60 days the account's data is
  deleted. Deletion has a dry-run mode, logs every account it removes, and never touches an
  account whose subscription is active.
- A way to **return to a lapsed account**: a cancelled subscription cannot be reopened, so a
  lapsed customer proves the account is theirs with a code emailed to the address on file,
  and a new subscription is attached to the same account.
- Three changes to the server: a new admin route to **delete a user and their data**, because none exists; two **scoped admin tokens** (provisioning and deletion) so that the public billing Worker cannot delete; and an **invite that carries its user's quota**, because a quota cannot be set on a user who does not exist yet.
- Nothing changes in the protocol's other routes, the format, the local state schema or the
  Worker's tables.

## Capabilities

### New Capabilities
- `hosted-billing`: how a payment becomes an account and a quota, and how a lapse becomes a
  read-only account and then a deletion.

### Modified Capabilities
- `server-admin`: an operator can delete a user, with the data of the namespaces they own; a provisioning and a deletion token each allow only their own routes; and an invite can carry the quota its user is created with.

## Impact

- New: `site/`, the product site, served at `klenba.app` and deployed by the owner. The billing Workers (a public one and a cron-only deletion one, each with its own secrets: Paddle's webhook secret and a provisioning token for the first, a deletion token for the second),
  the static pages, and an email sender.
- `klenba-rules`, `klenba-server`, `klenba-worker`: delete-user, with conformance cases run
  by both backends; `klenba admin` and `klenba-server admin` gain a command; docs/protocol.md
  and docs/server.md change with it.
- Open and not decided here (design.md): Paddle's approval of the product, its terms below
  $10 and its payout fees to an Australian bank; (the credential split is decided);
  monthly versus yearly prices; the email provider; a fair-use allowance.
- Non-goals: a GUI, a cheaper storage backend, a website beyond the product site, the checkout and status
  pages, any change to the protocol's other routes or the format.
