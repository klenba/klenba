-- The hosted service's records (D3), in a D1 database that the public billing Worker and
-- the deletion Worker both bind. Applied with `wrangler d1 migrations apply`; append new
-- files, never edit one.

CREATE TABLE subscriptions (
    subscription_id  TEXT PRIMARY KEY,
    username         TEXT NOT NULL,
    email            TEXT NOT NULL,
    plan             TEXT NOT NULL,
    period           TEXT NOT NULL,
    lapsed_at        INTEGER,
    lapse_warned_at  INTEGER,
    final_warned_at  INTEGER,
    last_usage_bytes INTEGER NOT NULL DEFAULT 0,
    deleted_at       INTEGER
) STRICT;

-- One live subscription per username. A deleted account's name is free again.
CREATE UNIQUE INDEX subscriptions_username ON subscriptions (username)
    WHERE deleted_at IS NULL;

-- Appended to, never rewritten: every attempt to delete an account (D7).
CREATE TABLE deletion_log (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    username        TEXT NOT NULL,
    subscription_id TEXT NOT NULL,
    deleted_at      INTEGER NOT NULL,
    usage_bytes     INTEGER NOT NULL,
    plan            TEXT NOT NULL
) STRICT;
