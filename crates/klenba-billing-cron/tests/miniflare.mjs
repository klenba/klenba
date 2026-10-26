// Runs the deletion Worker for its tests under Miniflare, as klenba-billing-web's tests
// do. The D1 database holds one account lapsed since the epoch and warned a second
// later, so a pass finds it due; the tests look at what the pass did to it.
//
//   node tests/miniflare.mjs <crate directory> <port, or 0 for any> <storage directory>
//
// It prints `ready on <url>` once the Worker listens, and `state on <url>` for a second,
// plain server, since the Worker itself has no route: GET /run triggers the
// scheduled event, and any other path answers what the database holds.

import { readFileSync, readdirSync } from "node:fs";
import { createServer } from "node:http";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";

const [crate, port, storage] = process.argv.slice(2);

const options = convertV4MiniflareOptions({
  host: "127.0.0.1",
  port: Number(port),
  modulesRoot: `${crate}/build`,
  modules: [
    { type: "ESModule", path: `${crate}/build/index.js` },
    { type: "CompiledWasm", path: `${crate}/build/index_bg.wasm` },
  ],
  compatibilityDate: "2025-09-01",
  d1Databases: { DB: "klenba-billing-test" },
  // The deployed settings (wrangler.toml), with a token and an address nothing listens on.
  bindings: {
    KLENBA_API_URL: "http://127.0.0.1:1",
    KLENBA_DELETION_TOKEN: "test-deletion-token",
    DRY_RUN: "true",
  },
});
// Miniflare 5's own setting: the converter has no equivalent for it.
options.resourcePersistencePath = storage;

const mf = new Miniflare(options);
const url = await mf.ready;

const db = await mf.getD1Database("DB");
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
for (const statement of statements) {
  await db.prepare(statement).run();
}
await db
  .prepare(
    "INSERT INTO subscriptions (subscription_id, username, email, plan, period, lapsed_at, " +
      "lapse_warned_at, final_warned_at, last_usage_bytes) " +
      "VALUES ('sub_old', 'ana', 'ana@example.com', 'gb100', 'monthly', 0, 0, 1, 42)",
  )
  .run();

const state = createServer(async (req, res) => {
  if (req.url === "/run") {
    const worker = await mf.getWorker();
    const result = await worker.scheduled({ cron: "0 4 * * *" });
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify(result));
    return;
  }
  const subscriptions = (await db.prepare("SELECT * FROM subscriptions").all()).results;
  const deletion_log = (await db.prepare("SELECT * FROM deletion_log").all()).results;
  res.setHeader("content-type", "application/json");
  res.end(JSON.stringify({ subscriptions, deletion_log }));
});
await new Promise((resolve) => state.listen(0, "127.0.0.1", resolve));

console.log(`state on http://127.0.0.1:${state.address().port}`);
console.log(`ready on ${url}`);
