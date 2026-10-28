-- When a delivery began to send the invite or the link to choose another name, so that the
-- events of one purchase, which arrive together, send one mail.
ALTER TABLE invite_pickups ADD COLUMN mailing_at INTEGER;
ALTER TABLE name_requests ADD COLUMN mailing_at INTEGER;
