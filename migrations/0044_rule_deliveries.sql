-- A rule's revision and publication time move only when the text a card offers changes, so no
-- other update offers it again. The trigger also covers a tagged server after a rollback.
ALTER TABLE memories
    ADD COLUMN rule_revision bigint NOT NULL DEFAULT 1,
    ADD COLUMN rule_published_at timestamptz;

CREATE FUNCTION cairn_publish_rule_text() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.rule_revision := OLD.rule_revision + 1;
    NEW.rule_published_at := clock_timestamp();
    RETURN NEW;
END;
$$;
CREATE TRIGGER publish_rule_text BEFORE UPDATE OF title, summary ON memories
    FOR EACH ROW WHEN ((OLD.title, OLD.summary) IS DISTINCT FROM (NEW.title, NEW.summary))
    EXECUTE FUNCTION cairn_publish_rule_text();

-- The range the rule polls read. 0040's index stays for tagged servers.
CREATE INDEX memories_rule_published_idx ON memories ((coalesce(rule_published_at, created_at)))
    WHERE kind = 'rule' AND status = 'active';

-- One row per rule card offered, kept for good: it answers a late acknowledgement and records
-- which wording a conversation saw. It holds no rule text, and no foreign key that removing a
-- memory or project could cascade into. No tagged server sweeps it.
CREATE TABLE rule_deliveries (
    receipt_id  text PRIMARY KEY,
    person_id   text NOT NULL REFERENCES accounts ON DELETE CASCADE,
    session_id  text NOT NULL,
    memory_id   text NOT NULL,
    revision    bigint NOT NULL,
    project_id  text,
    chat_hash   text,
    thread_hash text,
    -- The device offered the card, then every device that polled it or took it over.
    device_ids  text[] NOT NULL,
    state       text NOT NULL DEFAULT 'pending'
                    CHECK (state IN ('pending', 'confirmed', 'cancelled')),
    offered_at  timestamptz NOT NULL DEFAULT now(),
    settled_at  timestamptz,
    used_at     timestamptz
);
-- A conversation holds few receipts however many a person has.
CREATE INDEX rule_deliveries_session_idx ON rule_deliveries (person_id, session_id, memory_id);
