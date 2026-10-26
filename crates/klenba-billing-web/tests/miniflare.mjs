// Runs the billing Worker for its tests under Miniflare, as the API Worker's tests do
// (crates/klenba-worker/tests/miniflare.mjs): the harness (tests/common/mod.rs) builds
// the Worker, starts this, and stops it when the tests end.
//
//   node tests/miniflare.mjs <crate directory> <port, or 0 for any> <storage directory>
//
// It prints `ready on <url>` once it listens. The D1 database is the tests' own, made
// with the migrations the deployed one is made with.

import { readFileSync, readdirSync } from "node:fs";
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
  bindings: {
    KLENBA_API_URL: "http://127.0.0.1:1",
    PADDLE_WEBHOOK_SECRET: "pdl_ntfset_test_secret",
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

console.log(`ready on ${url}`);
