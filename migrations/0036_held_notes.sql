-- 0.1.17: a note distilled from an automated session is held until an agent saves the same note.
-- The check gains one allowed value. Existing rows are not rewritten.
ALTER TABLE memories DROP CONSTRAINT memories_status_check;
ALTER TABLE memories ADD CONSTRAINT memories_status_check
    CHECK (status IN ('active', 'stale', 'superseded', 'forgotten', 'held'));
