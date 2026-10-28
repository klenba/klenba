-- When a delivery began to ask the server for a subscription's invite, so that two
-- deliveries at once ask once.
ALTER TABLE subscriptions ADD COLUMN inviting_at INTEGER;
