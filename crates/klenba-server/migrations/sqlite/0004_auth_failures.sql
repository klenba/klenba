-- Failed authentication attempts, for throttling: one row per attempt against each key,
-- `user:<username>` or `ip:<address>`. Kept here rather than in memory so that a restart
-- does not reset them. Rows older than the throttling window are deleted as new ones are
-- added.
CREATE TABLE auth_failures (
    key TEXT    NOT NULL,
    at  INTEGER NOT NULL
) STRICT;

CREATE INDEX auth_failures_by_key ON auth_failures (key, at);
CREATE INDEX auth_failures_by_time ON auth_failures (at);
