# Proposal

## Why

The server is to move onto Cloudflare: Workers for the server, with the database in Durable Objects, one object per namespace (that object is the namespace's write lock) and one for accounts. Moving the database cannot happen on its own. A Durable Object is reachable only from a Worker, and it cannot keep a transaction open between requests. Today, though, every rule talks to the database through `StoreTx`: many small calls, all under a lock held from the first read to the commit. Done remotely, one commit of a thousand operations would take thousands of round trips. So the rules have to run inside the objects. This change is the first of three steps. It reshapes the server at home, on SQLite, so that each rule belongs to exactly one of the future objects.

## What Changes

- **Two services, each with its own tables.** Accounts covers users, invites, devices, mounts and which user owns each namespace. Namespace covers one namespace's entries, revisions, chunk records, sequence counter and usage. Neither service reads or writes the other's tables.
- **Coarse calls.** A namespace is used only through whole operations:
  - a commit, and a page of changes or revisions;
  - which chunks are missing, and where a chunk's bytes are;
  - recording an uploaded chunk against a quota;
  - cleanup, and the sweep for leftover bytes;
  - waiting for a change, its sequence value and its usage.

  Each of these calls is at most one transaction, and none of them calls the accounts service. The accounts functions become coarse calls in the same way.
- **The HTTP layer puts them together.** It signs the device in through accounts, checks the namespace is mounted, then calls the namespace. For an upload it stores the bytes, asks accounts for the owner's quota, and records the chunk. For `/v1/wait` it asks each namespace the client named. For account usage it adds up the usage of the namespaces the user owns. This layer is what becomes the Worker.
- **Per-namespace housekeeping.** Cleanup and the leftover-bytes sweep run once per namespace, and the sweep lists only that namespace's bytes. The Durable Objects' own timers (alarms) will run these later.
- **Home-only operations move out of the shared interfaces.** The chunk-store check at startup, `move-chunks` and the `server_meta` facts become the SQLite store's own methods; the Worker will not need them.
- **Two conformance suites instead of one.** The Durable Object version must pass the namespace suite in step 2.
- Nothing changes for clients: the same API, the same responses and errors, the same database and data. There is no migration. The admin commands still work on the database directly, and login throttling stays in the server's memory.
- Not in this change: the Worker, Durable Objects, an admin HTTP endpoint, shared folders, any change to the database schema.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. This is a restructuring with no change in behaviour, so the change sets `skip_specs`. The existing requirements stay the guide: namespace access, serialized writes, change notification, quotas and cleanup, all unchanged.

## Impact

- `crates/klenba-server/src/store/`:
  - `Store` and `StoreTx` split into an accounts pair and a namespace pair. The namespace transaction is bound to one namespace, and the SQLite store implements both.
  - The conformance suite splits in two.
- `crates/klenba-server/src/sync.rs` and `chunks.rs`: the sync and chunk rules move behind the namespace service.
- `accounts.rs`: its functions move to the accounts traits, with a few new calls (the owner's quota and other namespaces, namespaces owned, every namespace).
- `crates/klenba-server/src/http/`: handlers compose the calls; the mount check moves here from inside the transactions.
- `lib.rs`: the hourly cleanup and daily sweep loop over namespaces.
- `blob/`: listing the bytes of one namespace.
- `admin.rs`, `datadir.rs`, `move_chunks.rs`: they use the SQLite store's own methods and the accounts calls.
- Tests: the existing server and client tests stay as they are, as the check that nothing changed; the namespace and accounts suites are new.
- No new dependencies. No protocol, client or deployment changes: the home server upgrades like any other release.
