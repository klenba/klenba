-- Each chunk records the name its bytes are stored under: the suffix after its ID, or
-- NULL for a chunk stored on disk before names existed, which keeps its old path.
ALTER TABLE chunks ADD COLUMN blob_name TEXT;

-- Facts about the server itself. `chunk_store` is where the chunks' bytes are: `disk`,
-- or `s3:<endpoint>/<bucket>`. Every chunk so far is on disk.
CREATE TABLE server_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

INSERT INTO server_meta (key, value) VALUES ('chunk_store', 'disk');
