-- A customer who paid for a name that was taken before their payment made an account (D15).
-- They choose another with the token, which only they have: it is a secret until the name
-- is chosen. Applied with `wrangler d1 migrations apply`; append new files, never edit one.

CREATE TABLE name_requests (
    subscription_id TEXT PRIMARY KEY,
    email           TEXT NOT NULL,
    token           TEXT NOT NULL UNIQUE,
    created_at      INTEGER NOT NULL,
    mailed_at       INTEGER
) STRICT;
