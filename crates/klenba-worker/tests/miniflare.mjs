// Runs the Worker for its tests under Miniflare, the local Workers runtime wrangler
// itself uses, but with no proxy between the tests and the Worker: Miniflare's entry
// point calls the Worker inside the same workerd process. The harness
// (tests/common/mod.rs) builds the Worker, starts this, and stops it when the tests end.
//
//   node tests/miniflare.mjs <crate directory> <port, or 0 for any> <storage directory>
//
// It prints `ready on <url>` once it listens, which the harness reads.
//
// The objects and the bucket are the deployed Worker's (wrangler.toml); the bucket's
// contents, the objects' storage and the admin token are the tests' own.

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
  durableObjects: {
    NAMESPACE: { className: "NamespaceObject", useSQLite: true },
    ACCOUNTS: { className: "AccountsObject", useSQLite: true },
  },
  r2Buckets: ["CHUNKS"],
  bindings: {
    KLENBA_ADMIN_TOKEN: "test-admin-token",
    KLENBA_PROVISIONING_TOKEN: "test-provisioning-token",
    KLENBA_DELETION_TOKEN: "test-deletion-token",
    // The backup key, as `tests/common/mod.rs`'s backup_key().
    KLENBA_BACKUP_KEY: "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0",
  },
});
// Miniflare 5's own setting: the converter has no equivalent for it.
options.resourcePersistencePath = storage;

const mf = new Miniflare(options);
console.log(`ready on ${await mf.ready}`);
