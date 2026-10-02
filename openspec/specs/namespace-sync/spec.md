# namespace-sync Specification

## Purpose
Defines how clients learn what changed in a namespace, how they commit their own changes with conflict detection, which tree rules the server enforces without seeing names or contents, and how clients are told promptly that something changed.

## Requirements

### Requirement: Namespace access
A user SHALL be able to read, write and wait on only the namespaces mounted for them. Requests naming any other namespace SHALL get 403.

#### Scenario: Another user's namespace
- **WHEN** a user requests the changes feed, commits to, or uploads a chunk to a namespace not mounted for them
- **THEN** the server returns 403 and reveals nothing about that namespace

### Requirement: Sequence numbers
Every successful operation in a namespace SHALL assign the entry the next value of the namespace's sequence counter, and the revision the operation creates SHALL record the same value. Sequence values SHALL be unique within a namespace and SHALL become visible to readers in increasing order, so a reader never sees a value before a smaller one.

#### Scenario: Increasing sequence
- **WHEN** three operations succeed one after another in a namespace
- **THEN** the affected entries carry three increasing sequence values, each larger than any value before them

#### Scenario: A revision keeps its sequence value
- **WHEN** an entry is updated twice after being created
- **THEN** its three revisions carry the three sequence values their operations were given, and the entry carries the last of them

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

### Requirement: Conflict detection
Each failed operation SHALL report a conflict code and the entry's current state (or none when it does not exist). The codes are:
- `exists`: a `create` used an entry ID already used in this namespace;
- `not_found`: the entry does not exist;
- `deleted`: the entry is deleted;
- `stale`: `base_rev` is not the entry's current revision.

#### Scenario: Two devices edit the same file
- **WHEN** two devices both commit an update to one entry with the same `base_rev`
- **THEN** exactly one succeeds and the other receives `stale` with the winner's state

#### Scenario: Reused entry ID
- **WHEN** a `create` uses the ID of an entry that exists, even a deleted one
- **THEN** it fails with `exists`

### Requirement: Tree rules
The server SHALL enforce, for every operation, that:
- the parent is the root or a live folder (`parent_missing`, `parent_not_folder`);
- the root is never created as an entry: it always exists (`exists`);
- no other live entry in the same folder has the same name tag (`name_taken`);
- a `move` does not place an entry inside itself or its own subtree (`cycle`);
- a folder being deleted has no live children (`not_empty`);
- an entry's kind never changes (`kind_changed`).

#### Scenario: Same name from two devices
- **WHEN** two devices create entries with the same name tag in one folder
- **THEN** the first succeeds and the second fails with `name_taken`

#### Scenario: Move a folder into its own child
- **WHEN** a folder is moved into one of its descendants
- **THEN** the move fails with `cycle`

#### Scenario: Edit beats delete
- **WHEN** a device deletes a folder's known children and then the folder, while another device has meanwhile added a file to it
- **THEN** the known children are deleted, the folder's delete fails with `not_empty`, and the folder remains with the new file

#### Scenario: Child of a file
- **WHEN** an entry is created with a file as its parent
- **THEN** it fails with `parent_not_folder`

#### Scenario: Creating the root
- **WHEN** a commit creates an entry whose ID is the root's
- **THEN** it fails with `exists`, and the changes feed never carries an entry with the root's ID

### Requirement: Chunk references
A file's chunk references SHALL all name chunks stored in the same namespace, with lengths equal to the stored chunk sizes (`missing_chunks` otherwise). A folder SHALL have no chunk references (`folder_has_chunks` otherwise).

#### Scenario: Chunk not uploaded
- **WHEN** an update references a chunk ID that has not been uploaded to the namespace
- **THEN** it fails with `missing_chunks`

#### Scenario: Folder with content
- **WHEN** a folder is created with chunk references
- **THEN** it fails with `folder_has_chunks`

### Requirement: Committed data is retained
The server SHALL keep every committed revision, and every chunk referenced by any committed revision, including revisions that have been superseded and entries that have been deleted.

#### Scenario: Old content still available
- **WHEN** a file is updated to new content and then deleted
- **THEN** the chunks of its first revision can still be downloaded

### Requirement: Serialized writes
Commits, chunk registration and chunk cleanup in the same namespace SHALL NOT interleave: each SHALL observe the complete effects of the ones before it.

#### Scenario: Concurrent commits
- **WHEN** many clients commit creates with the same name tag in one folder at the same moment
- **THEN** exactly one succeeds and every other receives `name_taken`

### Requirement: Change notification
`POST /v1/wait` SHALL take a map of namespace IDs to cursors and a timeout. It SHALL return at once the namespaces whose sequence value is already past their cursor; otherwise it SHALL return within about 10 seconds of a commit advancing one of them, or an empty list when the timeout passes. The timeout SHALL default to 50 seconds and SHALL be capped at 90 seconds.

#### Scenario: Already behind
- **WHEN** a client waits with a cursor older than the namespace's sequence value
- **THEN** the server returns that namespace immediately

#### Scenario: Woken by a commit
- **WHEN** a client is waiting and another device commits to the namespace
- **THEN** the waiting request returns that namespace within about 10 seconds, well before the timeout

#### Scenario: Nothing happens
- **WHEN** no commit happens during the timeout
- **THEN** the server returns an empty list after the timeout

### Requirement: Revision feed
`GET /v1/namespaces/{ns}/revisions?since=N` SHALL return, ordered by sequence value, every revision in the namespace whose sequence value is greater than `N`, including revisions that have been superseded and revisions of deleted entries. Each revision SHALL carry its entry ID, revision number, sequence value, parent ID, kind, name tag, deleted flag, encrypted metadata, chunk references, the time it was saved (Unix seconds) and the ID of the device that saved it, or none when that is not known. The response SHALL include a `cursor` to use as the next `since` and a `more` flag. At most 1000 revisions SHALL be returned per page, fewer if the client asks for a smaller `limit`. Access SHALL follow the same rules as the changes feed.

#### Scenario: Every version of a file
- **WHEN** a file is created and then updated four times, and a client requests revisions since 0
- **THEN** it receives five revisions of that entry, in order, each with its own metadata and chunk references

#### Scenario: A deleted file's last version
- **WHEN** a file is deleted and a client requests revisions since 0
- **THEN** the revision before the deletion still carries the file's encrypted metadata and chunk references, followed by the deletion

#### Scenario: Paging
- **WHEN** a namespace has 2500 revisions and a client requests revisions since 0
- **THEN** it receives three pages (1000, 1000 and 500 revisions), with `more` true on the first two and false on the last

#### Scenario: Nothing new
- **WHEN** a client requests revisions since the namespace's current sequence value
- **THEN** it receives no revisions, `more` false, and the same cursor back

#### Scenario: Another account's namespace
- **WHEN** a device requests the revisions of a namespace its account has no access to
- **THEN** the request is refused as for the changes feed

### Requirement: Existing revisions are numbered on upgrade
When the server upgrades a database whose revisions do not record sequence values, it SHALL give each existing revision the sequence value of the operation that created it, in the order they were committed, and SHALL check that each entry's latest revision then carries the entry's current sequence value. If any does not, the server SHALL refuse to start and leave the database unchanged.

#### Scenario: Upgrade keeps the order
- **WHEN** a server with committed history is upgraded
- **THEN** the revision feed returns every existing revision, in the order it was committed, and the changes feed is unchanged

#### Scenario: Inconsistent history
- **WHEN** the revisions of an entry being upgraded do not match its current sequence value
- **THEN** the server refuses to start, says why, and the database is left as it was
