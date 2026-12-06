-- 0.1.17: stale is a label on an active memory (stale_cause), not a lifecycle status.
-- Stop writers from the previous binary before this migration runs. The status
-- CHECK still allows 'stale', so an old writer can put that status back.
-- Unqualified names follow 0001: the runner sets search_path to the tenant schema, then public.

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM memories WHERE status = 'stale' AND stale_cause IS NULL) THEN
        RAISE EXCEPTION '0035 refused: a memory is stale without stale_cause. Set stale_cause to missing or feedback on those rows, then migrate again. Cairn will not invent a cause.';
    END IF;
END $$;

UPDATE memories SET status = 'active' WHERE status = 'stale';

CREATE INDEX memories_stale_label_idx ON memories (status_changed_at)
    WHERE status = 'active' AND stale_cause IS NOT NULL;
