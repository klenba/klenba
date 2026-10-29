-- A returning customer's new subscription takes over the account of an old, lapsed one (D14):
-- the record keeps the account and changes its subscription. This notes when, so that an
-- event handled again does not ask the server for an invite for an account that exists.
ALTER TABLE subscriptions ADD COLUMN attached_at INTEGER;
