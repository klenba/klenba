# Running the hosted service

The owner's runbook for the paid, self-serve service (`openspec/changes/hosted-service`).
It covers what exists so far; each part still to come is marked, and filled in when it is
built. Nothing here is done by a version tag: the owner deploys each Worker by hand.

## What runs where

| Worker | Directory | Reachable | Holds | Can |
| --- | --- | --- | --- | --- |
| klenba (the API) | `crates/klenba-worker` | `api.klenba.app` | the admin token, and the two scoped tokens it checks | everything the server does |
| klenba-billing | `crates/klenba-billing-web` | public | the provisioning token | create invites, list users, set quotas; **cannot** disable or delete. Runs the daily lapse pass (below) |
| klenba-billing-cron | `crates/klenba-billing-cron` | nobody: no route, no fetch handler | the deletion token | disable and delete users; **cannot** create accounts or set quotas |

You keep the admin token. Neither billing Worker holds it. The billing Workers share one
D1 database, `klenba-billing`: the subscriptions and the deletion log.

## Set it up once

All commands run in the directory named, and `npm ci` comes first in each.

1. **The two scoped tokens.** Make each with `openssl rand -hex 32`, keep both in your
   password manager, and set them on the API Worker (`crates/klenba-worker`):

   ```sh
   npx wrangler secret put KLENBA_PROVISIONING_TOKEN --env=""
   npx wrangler secret put KLENBA_DELETION_TOKEN --env=""
   ```

   Wrangler warns that several environments exist; `--env=""` names the live one.
2. **The database**, in `crates/klenba-billing-web`:

   ```sh
   npx wrangler d1 create klenba-billing
   ```

   Put the `database_id` it prints in the `wrangler.toml` of **both**
   `crates/klenba-billing-web` and `crates/klenba-billing-cron`, then create the tables:

   ```sh
   npx wrangler d1 migrations apply klenba-billing --remote
   ```

   A new migration in `crates/klenba-billing/migrations` is applied the same way before the
   Workers that need it are deployed.
3. **The secrets of the billing Workers**, each the same value as on the API Worker:

   ```sh
   # in crates/klenba-billing-web
   npx wrangler secret put KLENBA_PROVISIONING_TOKEN
   # in crates/klenba-billing-cron
   npx wrangler secret put KLENBA_DELETION_TOKEN
   ```

4. **Deploy**, the API Worker first (it must know the tokens), then each billing Worker
   with `npx wrangler deploy` in its directory. Check the public one:
   `curl https://pay.klenba.app/health`. The public Worker is served at `pay.klenba.app`, a
   custom domain on the `klenba.app` zone that the first deploy sets up, as it did for
   `api.klenba.app`.

*The webhook.* The public Worker checks every Paddle event's signature at
`POST /paddle/webhook` with the secret of the Paddle notification destination that sends
it, then reads the subscription from Paddle and acts on that: a first payment makes an
invite with the plan's quota, and a name taken after the payment is answered with a link to
choose another (`POST /v1/choose-name`, which answers the site's origin only, and gives the invite code once when the name is made). The page after paying offers the choice at once, with the token that `POST /v1/checkout/status` hands it, and the emailed link opens `klenba.app/choose-name`, which reads the token from the link's fragment and does the same. A lapsed customer returns with a code: `POST /v1/return/ask` mails one to the address on the account, and `POST /v1/return/check` takes it and gives the token that the checkout carries, so their first payment is attached to the account and makes no invite. A failure is
answered 500, so Paddle sends the event again; the rules are safe to run twice. To set it up
(the sandbox first):

1. Apply the migrations that are new, `0003` to `0008` among them, from
   `crates/klenba-billing-web`: `npx wrangler d1 migrations apply klenba-billing --remote`.
2. In Paddle add a destination for `https://pay.klenba.app/paddle/webhook` with the
   subscription and transaction events, copy its secret key, and set it with
   `npx wrangler secret put PADDLE_WEBHOOK_SECRET`.
3. Create an API key in Paddle with read access to subscriptions, customers and transactions
   (without the last, the page after paying fails with a 403), and set it with
   `npx wrangler secret put PADDLE_API_KEY`.
4. Set up the sender (below). Until it works, the Worker fails each event that needs a mail,
   and Paddle sends it again.
5. Deploy.

Never paste a key anywhere else.

*Order of a deploy that adds an API route.* `klenba-billing-web` asks the API whether a name
is reserved (`GET /v1/admin/users/{username}/reserved`, which sees the names that an unused
invite holds and the users list does not). The API Worker must have that route first, so
release the version (the tag deploys `klenba-worker`) and only then deploy
`klenba-billing-web`; deployed first, the name check answers an error until the API catches up.

*Email.* The invite and the warnings go out through Cloudflare Email Service's `send_email`
binding (`EMAIL` in `crates/klenba-billing-web/wrangler.toml`), from `MAIL_FROM`
(`noreply@klenba.app`), with replies to `support@klenba.app`. There is no key to set. It needs the
Workers Paid plan, and `klenba.app` on Cloudflare DNS. Email Service was in beta when this
was written, so test delivery before you rely on it:

1. In the Cloudflare dashboard, under Compute, Email Service, Email Sending, choose
   **Onboard Domain** and pick `klenba.app`. It adds SPF, DKIM and DMARC records on the
   `cf-bounce` subdomain, which do not touch the MX records that Email Routing uses for
   `support@klenba.app`. Records usually take 5 to 15 minutes to spread.
2. Deploy `klenba-billing-web` and make a sandbox purchase with an address you can read.
   Do it for a Gmail, an Outlook and a self-hosted address, and look in the spam folder too.
   If any lands in spam or is refused, reopen D9.
3. A new account starts with a daily sending quota that Cloudflare does not publish and
   raises over time; a refusal appears in the Worker's log as
   `sending mail failed: E_DAILY_LIMIT_EXCEEDED`. The code is all the log keeps of a failure:
   never an address.

*The daily lapse pass.* `klenba-billing-web` also runs a cron at 03:00 UTC, an hour before the
deletion pass (`[triggers]` in its `wrangler.toml`; a deploy sets it up). For each live
record it reads the subscription from Paddle and puts the account right: a cancelled
subscription whose term has ended is made read-only (quota zero) and the customer is
emailed the deletion date; a subscription paid again clears the lapse and restores the
plan's quota; a lapse 53 days old or more gets the last reminder, 7 days before the
deletion. It also keeps a lapsed account's usage for the deletion log. Each notice goes
out once, however many passes run. Read it in the Worker's logs (`npx wrangler tail`):

```
lapse pass: 0 failed
lapse pass: 1 failed; sub_01h... failed: sending mail failed: E_DAILY_LIMIT_EXCEEDED
```

A subscription that fails is tried again the next day, and the others are done. The
deletion pass will not delete an account whose last reminder is not recorded, so a failing
sender stops deletions as well as emails. Events already do the same work as they arrive;
the pass is what catches a missed one.

*The checkout pages.* `site/public/checkout.html` and `welcome.html` are served by `site`
with the other pages (`npx wrangler@4.145.0 deploy` in `site`), at `klenba.app/checkout`.
They are not linked and carry `noindex`, so a sandbox checkout is not on the public site's
menus. They hold the sandbox's client-side token and prices; a test checks the prices
against `klenba-billing-web`'s `PADDLE_PRICES`. Going live changes the token, the
environment and the prices in the page together with the Worker's settings.

*Still to come, with the Paddle sandbox:* the products
and the checkout pages.

## The deletion Worker: dry run first

The deletion Worker runs once a day (04:00 UTC). It starts in **dry run**: it works out
which accounts are due, reads each one's state from the payment provider, and changes
nothing. It deletes only when its `DRY_RUN` setting in `wrangler.toml` is exactly
`false`; anything else, a typo included, is a dry run.

Read what it did in the Worker's logs (`npx wrangler tail`, or PostHog). Each pass logs
one line, with subscription IDs and counts and never a username:

```
deletion pass (dry run): 0 deleted, 1 would be deleted, 3 skipped, 0 failed; would delete: sub_01h...
```

Run it in dry run for the first month after launch, and read every line. Turn deletion on
only when each account it listed as due was one you would have deleted yourself. To turn it
on, set `DRY_RUN = "false"` in `crates/klenba-billing-cron/wrangler.toml` and deploy; to
turn it off, set it back and deploy.

It deletes an account only when all of these hold: the lapse is 60 days old, the last
warning email was sent at least 7 days ago, and the payment provider says the subscription
is not paid for. A failure to read the provider, to disable or to write the log leaves the
account as it was.

## Read the deletion log

Every deletion is appended to the `deletion_log` table, which outlives the account. The
log records an attempt before the delete is made, so a delete that failed is listed too,
and tried again the next day.

```sh
npx wrangler d1 execute klenba-billing --remote --command \
  "SELECT datetime(deleted_at, 'unixepoch') AS deleted, username, plan, usage_bytes FROM deletion_log ORDER BY id DESC LIMIT 50"
```

`usage_bytes` is the usage the daily lapse pass last saw, up to a day old. Backups of the
database: `npx wrangler d1 export klenba-billing --remote --output=klenba-billing.sql`
keeps a copy of both tables on your computer. Keep one after every month.

## After restoring the API Worker from a backup

A backup holds the accounts as they were when it was taken, including customers deleted
since. Restoring it brings them back, and their data with them. Delete them again, from
the deletion log, before you let the service run:

1. List the names to delete. This leaves out a name that a new customer has taken since:

   ```sh
   npx wrangler d1 execute klenba-billing --remote --command \
     "SELECT DISTINCT l.username FROM deletion_log l WHERE NOT EXISTS (SELECT 1 FROM subscriptions s WHERE s.username = l.username AND s.deleted_at IS NULL)"
   ```

2. For each name that the restored server lists (`klenba admin users`):

   ```sh
   klenba admin disable <username>
   klenba admin delete <username>
   ```

3. Run `klenba admin users` and check that none of the names is left.

The same applies to the backups the Worker keeps: until they are replaced (7 days), they
hold the data of a customer deleted today, as the terms say.

## When something goes wrong

*Still to come, with the sandbox:* a webhook that fails, an email that does not arrive,
and the monthly file-change threshold at which to step in (task 8.3).

Today, if a pass fails (`N failed` in its line): the reason follows each subscription ID.
"the payment provider is not set up yet" is the state until the Paddle client exists, and
means nothing was deleted.
