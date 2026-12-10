// Runs the billing Worker for its tests under Miniflare, as the API Worker's tests do
// (crates/klenba-worker/tests/miniflare.mjs): the harness (tests/common/mod.rs) builds
// the Worker, starts this, and stops it when the tests end.
//
//   node tests/miniflare.mjs <crate directory> <port, or 0 for any> <storage directory>
//
// It prints `ready on <url>` once it listens. The D1 databases are the tests' own, made
// with the migrations the deployed one is made with: `DB`, which the Worker uses, and
// `CONTRACTS`, which only the stores' contracts use, so they start from empty tables
// while the other tests write to `DB` beside them.

import { readFileSync, readdirSync } from "node:fs";
import { createServer } from "node:http";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";

const [crate, port, storage] = process.argv.slice(2);
 
// A stand-in for the two servers the Worker calls, started before Miniflare so that its
// address can be a binding: Paddle's API (a subscription `sub_<name>` is the 500 GB monthly
// plan, active, for the username `<name>`, and `sub_gone` is cancelled; a transaction
// `txn_<name>` started `sub_<name>`, `txn_pending…` has started none yet and `txn_missing`
// is unknown) and the klenba admin API (a username that starts with `taken` has an account
// already, `inuse` is a user, and `held…` has an invite nobody has used, so is reserved but
// not in the users list). It checks the
// bearer tokens, records what it was asked, and shows it at `/__world`.
const PRICE_500_MONTHLY = "pri_01m5w3z6893zexx1fd60fg11ay";
const PADDLE_KEY = "paddle-test-key";
const PROVISIONING_TOKEN = "test-provisioning-token";

const world = { invites: [], quota_calls: [], users_calls: 0, subscription_reads: {}, tokens: {}, mail: [] };

function reply(res, status, body) {
  res.writeHead(status, { "content-type": "application/json" });
  res.end(JSON.stringify(body));
}

async function body(req) {
  let text = "";
  for await (const chunk of req) text += chunk;
  return text ? JSON.parse(text) : null;
}

const server = createServer(async (req, res) => {
  const { pathname } = new URL(req.url, "http://world");
  if (pathname === "/__world") return reply(res, 200, world);
  // The daily cron trigger, run now; a record put in the database for it to find; and a
  // record as the database holds it.
  // What the checkout of a subscription carried: the username and the token of a verified
  // return code, for a returning customer.
  if (pathname === "/__token" && req.method === "POST") {
    const r = await body(req);
    world.tokens[r.name] = { username: r.username, token: r.token };
    return reply(res, 200, {});
  }
  if (pathname === "/__run") {
    await (await mf.getWorker("billing")).scheduled({ cron: "0 3 * * *" });
    return reply(res, 200, {});
  }
  if (pathname === "/__seed" && req.method === "POST") {
    const r = await body(req);
    await db
      .prepare(
        "INSERT INTO subscriptions (subscription_id, username, email, plan, period, lapsed_at, lapse_warned_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
      )
      .bind(r.subscription_id, r.username, r.email, "gb500", "monthly", r.lapsed_at, r.lapse_warned_at)
      .run();
    return reply(res, 200, {});
  }
  if (pathname.startsWith("/__record/")) {
    const row = await db
      .prepare("SELECT * FROM subscriptions WHERE subscription_id = ?1")
      .bind(pathname.slice("/__record/".length))
      .first();
    return reply(res, 200, row);
  }
  // The mail the stand-in mailbox below was handed. A recipient that starts with `bounce`
  // is refused, as Cloudflare refuses an address it will not send to.
  if (pathname === "/__mail") {
    const message = await body(req);
    if (message.to.startsWith("bounce")) return reply(res, 422, {});
    world.mail.push(message);
    return reply(res, 200, {});
  }

  const bearer = req.headers.authorization;
  const isPaddle =
    pathname.startsWith("/subscriptions/") ||
    pathname.startsWith("/customers/") ||
    pathname.startsWith("/transactions/");
  if (bearer !== `Bearer ${isPaddle ? PADDLE_KEY : PROVISIONING_TOKEN}`) {
    return reply(res, 401, { error: "malformed", message: "no" });
  }

  let m;
  if ((m = pathname.match(/^\/subscriptions\/sub_([a-z0-9]+)$/))) {
    const name = m[1];
    world.subscription_reads[name] = (world.subscription_reads[name] ?? 0) + 1;
    if (name === "missing") return reply(res, 404, { error: { code: "not_found" } });
    const gone = name.startsWith("gone");
    return reply(res, 200, {
      data: {
        id: `sub_${name}`,
        status: gone ? "canceled" : "active",
        customer_id: `ctm_${name}`,
        items: [{ status: "active", quantity: 1, price: { id: PRICE_500_MONTHLY } }],
        custom_data: {
          username: world.tokens[name]?.username ?? (gone ? "gone" : name),
          return_token: world.tokens[name]?.token,
        },
        scheduled_change: null,
        canceled_at: gone ? "2020-01-01T00:00:00Z" : null,
      },
    });
  }
  if ((m = pathname.match(/^\/transactions\/txn_([a-z0-9]+)$/))) {
    const name = m[1];
    if (name === "missing") return reply(res, 404, { error: { code: "not_found" } });
    const subscription_id = name.startsWith("pending") ? null : `sub_${name}`;
    return reply(res, 200, { data: { id: `txn_${name}`, subscription_id } });
  }
  if ((m = pathname.match(/^\/customers\/ctm_([a-z0-9]+)$/))) {
    return reply(res, 200, { data: { id: `ctm_${m[1]}`, email: `${m[1]}@example.com` } });
  }
  if (pathname === "/v1/admin/invites" && req.method === "POST") {
    const request = await body(req);
    const taken =
      request.username.startsWith("taken") ||
      world.invites.some((i) => i.username === request.username);
    if (taken) {
      return reply(res, 400, {
        error: "malformed",
        message: `\`${request.username}\` already has an account or a pending invite`,
      });
    }
    world.invites.push({ username: request.username, quota_bytes: request.quota_bytes });
    const code = world.invites.length.toString(16).padStart(32, "0");
    return reply(res, 200, { code, expires_at: 1_900_000_000 });
  }
  if (pathname === "/v1/admin/users" && req.method === "GET") {
    world.users_calls += 1;
    const inuse = { username: "inuse", disabled: false, usage_bytes: 0, quota_bytes: null, devices: 1 };
    return reply(res, 200, { users: [inuse] });
  }
  if ((m = pathname.match(/^\/v1\/admin\/users\/([a-z0-9._-]+)\/reserved$/)) && req.method === "GET") {
    // As the server answers: a user has the name, or an invite nobody has used does.
    const held = m[1] === "inuse" || m[1].startsWith("held") || world.invites.some((i) => i.username === m[1]);
    return reply(res, 200, { reserved: held });
  }
  if ((m = pathname.match(/^\/v1\/admin\/users\/([a-z0-9._-]+)\/quota$/)) && req.method === "PUT") {
    world.quota_calls.push({ username: m[1], quota: (await body(req)).quota_bytes });
    // A user whose name starts with `have` has an account; any other has none yet.
    if (m[1].startsWith("have")) {
      res.writeHead(204);
      return res.end();
    }
    return reply(res, 404, { error: "not_found", message: "no such user yet" });
  }
  return reply(res, 404, { error: "not_found", message: "no route" });
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const worldUrl = `http://127.0.0.1:${server.address().port}`;

// Cloudflare Email Service's binding, as the Worker calls it (`env.EMAIL.send(message)`): a
// second Worker whose `send` hands the message to the stand-in server and answers with a
// message ID, or throws an error that has a `code`, as the real one does.
const mailbox = {
  name: "mailbox",
  compatibilityDate: "2025-09-01",
  modules: true,
  script: `
    import { WorkerEntrypoint } from "cloudflare:workers";
    export class Mailbox extends WorkerEntrypoint {
      async send(message) {
        const sent = await fetch(this.env.WORLD + "/__mail", {
          method: "POST",
          body: JSON.stringify(message),
        });
        if (!sent.ok) {
          const error = new Error("not sent");
          error.code = "E_RECIPIENT_NOT_ALLOWED";
          throw error;
        }
        return { messageId: "<test@klenba.app>" };
      }
    }
    export default { fetch() { return new Response("no"); } };
  `,
  bindings: { WORLD: worldUrl },
};

const options = convertV4MiniflareOptions({
  host: "127.0.0.1",
  port: Number(port),
  workers: [{
  name: "billing",
  modulesRoot: `${crate}/build`,
  modules: [
    { type: "ESModule", path: `${crate}/build/index.js` },
    { type: "CompiledWasm", path: `${crate}/build/index_bg.wasm` },
  ],
  compatibilityDate: "2025-09-01",
  d1Databases: { DB: "klenba-billing-test", CONTRACTS: "klenba-billing-contracts" },
  bindings: {
    KLENBA_API_URL: worldUrl,
    KLENBA_PROVISIONING_TOKEN: PROVISIONING_TOKEN,
    PADDLE_API_URL: worldUrl,
    PADDLE_API_KEY: PADDLE_KEY,
    PADDLE_PRICES: JSON.stringify({ [PRICE_500_MONTHLY]: "gb500:monthly" }),
    MAIL_FROM: "noreply@klenba.app",
    PADDLE_WEBHOOK_SECRET: "pdl_ntfset_test_secret",
  },
  serviceBindings: { EMAIL: { name: "mailbox", entrypoint: "Mailbox" } },
  }, mailbox],
});
// Miniflare 5's own setting: the converter has no equivalent for it.
options.resourcePersistencePath = storage;

const mf = new Miniflare(options);
const url = await mf.ready;

const db = await mf.getD1Database("DB", "billing");
const migrations = `${crate}/../klenba-billing/migrations`;
const migration = readdirSync(migrations)
  .filter((name) => name.endsWith(".sql"))
  .sort()
  .map((name) => readFileSync(`${migrations}/${name}`, "utf8"))
  .join("\n");
const statements = migration
  .split("\n")
  .filter((line) => !line.trim().startsWith("--"))
  .join("\n")
  .split(";")
  .map((s) => s.trim())
  .filter((s) => s.length > 0);
const contracts = await mf.getD1Database("CONTRACTS", "billing");
for (const database of [db, contracts]) {
  for (const statement of statements) {
    await database.prepare(statement).run();
  }
}

console.log(`world on ${worldUrl}`);
console.log(`ready on ${url}`);
