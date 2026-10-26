-- The codes of customers returning to a lapsed account (D14), and the count of requests
-- that limits them. Applied with `wrangler d1 migrations apply`; append new files, never
-- edit one.

-- One code per username: asking again replaces it. `token` is set when the code has been
-- entered right, and is what the checkout carries.
CREATE TABLE return_codes (
    username    TEXT PRIMARY KEY,
    email       TEXT NOT NULL,
    code        TEXT NOT NULL,
    issued_at   INTEGER NOT NULL,
    tries       INTEGER NOT NULL DEFAULT 0,
    token       TEXT,
    verified_at INTEGER
) STRICT;

-- One row per request for a code, by username or by address, to count in the last hour.
-- Cleared as it ages.
CREATE TABLE return_requests (
    id  INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL,
    at  INTEGER NOT NULL
) STRICT;

CREATE INDEX return_requests_key ON return_requests (key, at);
