-- The quota an invited user is created with: a quota cannot be set on a user who does not
-- exist yet, and the hosted service gives each customer their plan's size from the start.
ALTER TABLE invites ADD COLUMN quota_bytes INTEGER;
