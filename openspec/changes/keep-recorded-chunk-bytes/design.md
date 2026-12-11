# Design

## Context

See proposal.md for why. Both servers' uploads have the same shape: store the bytes under a name that is this write's alone, then call `record_chunk` (klenba-rules), which answers `Recorded`, `AlreadyStored` or `OverQuota`, or an error.

- klenba-worker (`front.rs`, `upload`): the bytes stream into R2; the Worker reads the envelope header back; `NamespaceStub::record` calls the namespace object. Anything but `Ok(Recorded)` deletes the bytes.
- klenba-server (`chunks.rs`, `upload`): the same, with a `match` whose `Err` arm deletes the bytes.

The sweep (`Namespace::unrecorded`, run by the daily alarm on klenba-worker and by the home server's cleanup) already removes bytes more than a day old that no chunk records under their name. It is what removes an upload interrupted between storing and recording.

## Goals / Non-Goals

**Goals:**
- No path on which an upload deletes bytes that a chunk row names.

**Non-Goals:**
- Finding or repairing rows that already name missing bytes. None is known.
- Retrying the record, or asking the object whether it recorded: the client's retry already does both (`missing` says stored, the upload answers 204).
- Removing unrecorded bytes sooner than the sweep does.

## Decisions

**D1. Delete on a known answer, keep on an error.** klenba-worker's upload deletes when the header read-back fails or is not an envelope (record was never called, so nothing can name the bytes), and when record answers `AlreadyStored` or `OverQuota`. An `Err` from record deletes nothing. Alternative: on an error, ask the object for the chunk's name and delete unless it matches. Rejected: a second call to an object that just failed, to save bytes the sweep removes anyway.

**D2. The same on klenba-server.** Its `Err` arm stops deleting. There a failed `record_chunk` almost always means the transaction rolled back, so this costs leftover bytes for a day on a database error and buys little; it is done so that the one spec holds for both servers and the two uploads keep reading alike. It is one line, and the owner can strike it without touching the rest.

**D3. A test route that loses one answer.** With the `conformance` feature, `POST /ns/<id>/__lose_record` arms the namespace object, in memory: its next `record` runs and commits as usual, then answers 500 in place of its answer. The test uploads through the front door, sees the upload fail, then sees the chunk reported stored and downloads it byte for byte. This is the real path from the front door through the stub, with only the answer replaced. Alternative: a rules conformance case. Rejected: the rule is in each server's upload, above `Namespace`, which the conformance cases do not reach; the API suite is black-box and cannot lose an answer.

klenba-server gets no new test: making `record_chunk` fail there needs a failing store that does not exist, for a one-line change. Its existing chunk tests must still pass.

## Risks / Trade-offs

- [Bytes of a failed, unrecorded upload stay up to a day] → The sweep removes them; they count against no quota. A client that retries stores new bytes under a new name, so the old ones cannot be mistaken for the chunk's.
- [The test route's flag is in the object's memory, so an object evicted between arming and the upload would not lose the answer, and the test would fail] → The two requests are sent one after the other; a failure is a false alarm, never a false pass.
- [The unverified premise: a Durable Object call may never fail after its write is durable] → Then the change only delays a deletion by a day in a rare case.
