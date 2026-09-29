-- The client's sync state, format 1. IDs are raw bytes; chunk lists are JSON.

-- The last state both this computer and the server agreed on, one row per entry,
-- plus the local file's fingerprint at that moment, and the inode a download for the
-- entry may have just put on disk (written before the download's rename).
CREATE TABLE synced (
    entry_id    BLOB PRIMARY KEY,
    parent_id   BLOB NOT NULL,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('file', 'dir')),
    rev         INTEGER NOT NULL,
    mtime_ns    INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    exec        INTEGER NOT NULL,
    chunks      TEXT NOT NULL,
    fp_size     INTEGER,
    fp_mtime_ns INTEGER,
    fp_inode    INTEGER,
    pending_inode INTEGER
) STRICT;

-- The server's latest state, as pulled from the changes feed.
CREATE TABLE remote (
    entry_id    BLOB PRIMARY KEY,
    parent_id   BLOB NOT NULL,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('file', 'dir')),
    rev         INTEGER NOT NULL,
    deleted     INTEGER NOT NULL,
    unreadable  INTEGER NOT NULL,
    mtime_ns    INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    exec        INTEGER NOT NULL,
    chunks      TEXT NOT NULL
) STRICT;

-- Items a run has moved out of the way into .klenba/tmp/move-<id>, written before each
-- move: where it came from and where it is going (JSON arrays of names), how many of the
-- last folders on the way the run was creating, which entry stops claiming its inode once
-- it arrives, and which entries' local item it is. The next run puts them back first.
CREATE TABLE stash (
    entry_id       BLOB PRIMARY KEY,
    from_path      TEXT NOT NULL,
    to_path        TEXT NOT NULL,
    new_folders    INTEGER NOT NULL,
    release_owner  BLOB,
    release_forget INTEGER NOT NULL,
    replaces       TEXT NOT NULL
) STRICT;

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

INSERT INTO meta (key, value) VALUES ('format', '1'), ('cursor', '0');
