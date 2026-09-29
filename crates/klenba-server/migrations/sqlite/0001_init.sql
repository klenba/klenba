-- klenba server schema, version 1. IDs are raw bytes; times are Unix seconds.

CREATE TABLE users (
    id                BLOB PRIMARY KEY,
    username          TEXT NOT NULL UNIQUE,
    disabled          INTEGER NOT NULL DEFAULT 0,
    quota_bytes       INTEGER,
    created_at        INTEGER NOT NULL,
    password_verifier BLOB NOT NULL,
    recovery_verifier BLOB NOT NULL,
    bundle            BLOB NOT NULL,
    bundle_rev        INTEGER NOT NULL
) STRICT;

CREATE TABLE invites (
    code_hash    BLOB PRIMARY KEY,
    username     TEXT NOT NULL,
    user_id      BLOB NOT NULL,
    namespace_id BLOB NOT NULL,
    created_at   INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL,
    used_at      INTEGER
) STRICT;

CREATE INDEX invites_username ON invites (username);

CREATE TABLE devices (
    id           BLOB PRIMARY KEY,
    user_id      BLOB NOT NULL REFERENCES users (id),
    name         TEXT NOT NULL,
    token_hash   BLOB NOT NULL UNIQUE,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL
) STRICT;

CREATE TABLE namespaces (
    id            BLOB PRIMARY KEY,
    owner_user_id BLOB NOT NULL REFERENCES users (id),
    seq           INTEGER NOT NULL DEFAULT 0,
    usage_bytes   INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE mounts (
    user_id      BLOB NOT NULL REFERENCES users (id),
    namespace_id BLOB NOT NULL REFERENCES namespaces (id),
    path         TEXT NOT NULL,
    PRIMARY KEY (user_id, namespace_id)
) STRICT;

-- Each entry's current state. `seq` orders the changes feed.
CREATE TABLE entries (
    namespace_id BLOB NOT NULL REFERENCES namespaces (id),
    entry_id     BLOB NOT NULL,
    parent_id    BLOB NOT NULL,
    kind         TEXT NOT NULL CHECK (kind IN ('file', 'dir')),
    name_tag     BLOB NOT NULL,
    rev          INTEGER NOT NULL,
    deleted      INTEGER NOT NULL,
    seq          INTEGER NOT NULL,
    PRIMARY KEY (namespace_id, entry_id)
) STRICT;

-- Backstop for the name rule: no two live entries share a name tag in one folder.
CREATE UNIQUE INDEX entries_live_name ON entries (namespace_id, parent_id, name_tag) WHERE deleted = 0;
CREATE INDEX entries_seq ON entries (namespace_id, seq);
CREATE INDEX entries_live_parent ON entries (namespace_id, parent_id) WHERE deleted = 0;

-- Every committed revision, kept for history.
CREATE TABLE revisions (
    namespace_id       BLOB NOT NULL,
    entry_id           BLOB NOT NULL,
    rev                INTEGER NOT NULL,
    parent_id          BLOB NOT NULL,
    kind               TEXT NOT NULL,
    name_tag           BLOB NOT NULL,
    deleted            INTEGER NOT NULL,
    encrypted_metadata BLOB NOT NULL,
    device_id          BLOB,
    created_at         INTEGER NOT NULL,
    PRIMARY KEY (namespace_id, entry_id, rev)
) STRICT;

CREATE TABLE revision_chunks (
    namespace_id  BLOB NOT NULL,
    entry_id      BLOB NOT NULL,
    rev           INTEGER NOT NULL,
    position      INTEGER NOT NULL,
    chunk_id      BLOB NOT NULL,
    encrypted_len INTEGER NOT NULL,
    PRIMARY KEY (namespace_id, entry_id, rev, position)
) STRICT;

-- Stored chunks. `referenced` is set once any committed revision uses the chunk.
CREATE TABLE chunks (
    namespace_id BLOB NOT NULL REFERENCES namespaces (id),
    chunk_id     BLOB NOT NULL,
    size         INTEGER NOT NULL,
    created_at   INTEGER NOT NULL,
    referenced   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (namespace_id, chunk_id)
) STRICT;

CREATE INDEX chunks_unreferenced ON chunks (namespace_id, created_at) WHERE referenced = 0;
