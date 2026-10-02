## MODIFIED Requirements

### Requirement: Changes feed
`GET /v1/namespaces/{ns}/changes?since=N` SHALL return, ordered by sequence value, the current state of every entry whose sequence value is greater than `N`: its ID, parent ID, kind, name tag, revision, deleted flag, encrypted metadata and chunk references. Deleted entries SHALL be included as tombstones. The response SHALL include a `cursor` to use as the next `since` and a `more` flag. At most 1000 entries SHALL be returned per page, fewer if the client asks for a smaller `limit`. A query that does not parse, or a `since` above 9223372036854775807, SHALL be answered with a JSON 400 `malformed`.

#### Scenario: First sync
- **WHEN** a client requests changes since 0 in a namespace with 2500 live entries
- **THEN** it receives three pages (1000, 1000 and 500 entries), with `more` true on the first two and false on the last

#### Scenario: Catching up after a long absence
- **WHEN** an entry was updated five times while a client was offline
- **THEN** the feed returns that entry once, in its latest state

#### Scenario: Deletions are visible
- **WHEN** an entry is deleted after a client's cursor
- **THEN** the feed returns the entry with its deleted flag set

#### Scenario: Nothing new
- **WHEN** a client requests changes since the namespace's current sequence value
- **THEN** it receives no entries, `more` false, and the same cursor back

#### Scenario: A bad query
- **WHEN** a client requests changes with `since=abc` or `since=18446744073709551615`
- **THEN** it receives a JSON 400 `malformed`

### Requirement: Commit operations
`POST /v1/namespaces/{ns}/commit` SHALL accept up to 1000 operations and apply them in order within one transaction, returning one result per operation. Each operation SHALL succeed or fail on its own; a failed operation SHALL NOT prevent later ones. Later operations SHALL see the effects of earlier successful ones. The operations are:
- `create`: a new entry with a client-chosen entry ID, parent ID, kind, name tag, encrypted metadata and chunk references; its revision is 1.
- `update`: new encrypted metadata and chunk references for an entry at `base_rev`; its revision becomes `base_rev + 1`.
- `move`: a new parent ID, name tag and encrypted metadata for an entry at `base_rev`; its revision becomes `base_rev + 1`.
- `delete`: marks an entry at `base_rev` deleted; its revision becomes `base_rev + 1`.
A successful result SHALL carry the new revision and sequence value. Encrypted metadata larger than 4 KiB, an operation listing more than 100 000 chunks, and batches of more than 1000 operations SHALL be rejected with 400, applying nothing.

#### Scenario: Folder and contents in one batch
- **WHEN** a commit creates a folder and then two files inside it
- **THEN** all three succeed, the folder at revision 1 and each file at revision 1

#### Scenario: One conflict does not sink the batch
- **WHEN** a batch of 100 updates contains one stale `base_rev`
- **THEN** 99 operations succeed and one reports a conflict

#### Scenario: Revision known in advance
- **WHEN** an update is committed with `base_rev` 4
- **THEN** the entry's new revision is 5

#### Scenario: Too many chunks in one operation
- **WHEN** a `create` lists 100 001 chunks
- **THEN** the commit is rejected with 400 and nothing is applied
