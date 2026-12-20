-- The first delivered brief starts the window for rules saved by another session.
ALTER TABLE sessions ADD COLUMN rule_recall_after timestamptz;
