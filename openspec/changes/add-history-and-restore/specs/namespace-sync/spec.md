# Spec Delta

## MODIFIED Requirements

### Requirement: Sequence numbers
Every successful operation in a namespace SHALL assign the entry the next value of the namespace's sequence counter, and the revision the operation creates SHALL record the same value. Sequence values SHALL be unique within a namespace and SHALL become visible to readers in increasing order, so a reader never sees a value before a smaller one.

#### Scenario: Increasing sequence
- **WHEN** three operations succeed one after another in a namespace
- **THEN** the affected entries carry three increasing sequence values, each larger than any value before them

#### Scenario: A revision keeps its sequence value
- **WHEN** an entry is updated twice after being created
- **THEN** its three revisions carry the three sequence values their operations were given, and the entry carries the last of them

## ADDED Requirements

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
