-- The account's history: every revision the revision feed returned, decrypted, so that
-- `klenba history` and `klenba restore` can answer from it. Filled when those commands
-- run, starting at `history_cursor`. A live revision has a name (and, for a file, its
-- size, executable bit and chunks); a deletion and an unreadable revision have none.
CREATE TABLE history (
    seq        INTEGER PRIMARY KEY,
    entry_id   BLOB NOT NULL,
    rev        INTEGER NOT NULL,
    parent_id  BLOB NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('file', 'dir')),
    body       TEXT NOT NULL CHECK (body IN ('live', 'deleted', 'unreadable')),
    name       TEXT,
    mtime_ns   INTEGER,
    size       INTEGER,
    exec       INTEGER,
    chunks     TEXT,
    saved_at   INTEGER NOT NULL,
    device_id  BLOB
) STRICT;

INSERT INTO meta (key, value) VALUES ('history_cursor', '0');
