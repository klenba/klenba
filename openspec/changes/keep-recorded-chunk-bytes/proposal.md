# Proposal

## Why

An upload stores a chunk's bytes, then asks the namespace to record them. When that request fails, the server deletes the bytes, though a failure does not say the chunk was not recorded: on klenba-worker the namespace object can commit the row and the answer still be lost (the object reset by a deploy, or the connection dropped on the way back). The row then names bytes that are gone. The client retries, the chunk is reported stored, the upload answers 204, and a file is committed that no one can download. Issue #8 (must-fix).

Not verified: that a Durable Object call can fail after its write is durable. The code path that deletes on any error is certain, and no test covers it.

## What Changes

- An upload's bytes are deleted straight away only when the server knows no chunk records them: the bytes are not an envelope, another upload of the chunk was recorded first, or recording was refused as over quota.
- When recording fails with an error, the bytes are left where they are. If the chunk was recorded after all, it can be downloaded; if it was not, the daily sweep removes the bytes once they are a day old, as it already does for an upload interrupted between storing and recording.
- The same on both servers: klenba-worker's upload, where the failure can happen, and klenba-server's, which has the same branch.
- A test route in klenba-worker's `conformance` feature that makes a namespace object lose the answer of its next record, so a test can show the case.

No change to the HTTP API or to the client.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `chunk-storage`: a new requirement, that bytes a chunk may record are never deleted by the upload that stored them.

## Impact

- `crates/klenba-worker/src/front.rs` (`upload`), `crates/klenba-worker/src/lib.rs` and `conformance.rs` (the test route), `crates/klenba-worker/tests/workerd.rs` (the test).
- `crates/klenba-server/src/chunks.rs` (`upload`).
- Bytes of an upload whose recording failed, and was not committed, stay in the store for up to a day and an hour longer than now. They are not counted against any quota, since usage counts recorded chunks.
