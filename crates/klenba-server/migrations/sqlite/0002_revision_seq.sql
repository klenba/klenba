-- Revisions record the sequence value of the operation that created them, so the
-- revision feed can list every revision in the order it was committed.

ALTER TABLE revisions ADD COLUMN seq INTEGER NOT NULL DEFAULT 0;

-- Only commits insert revisions, one per successful operation, and each operation takes
-- the namespace's next sequence value: so the k-th revision inserted in a namespace has
-- sequence value k. Revisions are never deleted, so rowid order is insertion order.
UPDATE revisions SET seq = numbered.n
FROM (
    SELECT rowid AS r, ROW_NUMBER() OVER (PARTITION BY namespace_id ORDER BY rowid) AS n
    FROM revisions
) AS numbered
WHERE revisions.rowid = numbered.r;

-- Refuse, rolling everything back, unless the numbering agrees with what the database
-- already records: each namespace's counter equals its number of revisions, and each
-- entry's latest revision carries the entry's sequence value.
CREATE TEMP TABLE upgrade_check (
    ok INTEGER NOT NULL CONSTRAINT revision_history_matches_entries CHECK (ok = 1)
);
INSERT INTO upgrade_check SELECT
    NOT EXISTS (
        SELECT 1 FROM namespaces n
        WHERE n.seq != (SELECT COUNT(*) FROM revisions r WHERE r.namespace_id = n.id)
    )
    AND NOT EXISTS (
        SELECT 1 FROM entries e
        LEFT JOIN revisions r
            ON r.namespace_id = e.namespace_id AND r.entry_id = e.entry_id AND r.rev = e.rev
        WHERE r.seq IS NULL OR r.seq != e.seq
    );
DROP TABLE upgrade_check;

CREATE UNIQUE INDEX revisions_seq ON revisions (namespace_id, seq);
