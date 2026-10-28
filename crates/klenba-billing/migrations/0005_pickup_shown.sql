-- When the code was shown on the page the customer returns to (D12): once. Applied with
-- `wrangler d1 migrations apply`; append new files, never edit one.

ALTER TABLE invite_pickups ADD COLUMN shown_at INTEGER;
