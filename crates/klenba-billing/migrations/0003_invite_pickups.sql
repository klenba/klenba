-- The invite made for a first payment, kept until the customer has the code by email and
-- on the page they return to (D4, D12). The code is a secret until it is used: a row ends
-- with its invite. Applied with `wrangler d1 migrations apply`; append new files, never
-- edit one.

CREATE TABLE invite_pickups (
    subscription_id TEXT PRIMARY KEY,
    username        TEXT NOT NULL,
    code            TEXT NOT NULL,
    expires_at      INTEGER NOT NULL,
    mailed_at       INTEGER
) STRICT;
