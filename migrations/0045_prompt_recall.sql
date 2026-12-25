-- Prompt recall 0.1.24. Additive: a 0.1.23 server ignores the new column and index.

-- Set when the host compacts the conversation. The card left the agent's context, so it may be
-- shown again and no longer takes a slot. The row stays for the usage counts.
ALTER TABLE session_shown ADD COLUMN compacted_at timestamptz;

-- Silence is no longer read as failure: a card that says enough needs no fetch. A card muted by
-- that rule may show again. A `wrong` vote still stops automatic cards.
UPDATE push_usage SET muted = false WHERE muted;

-- Indonesian word stems. The generated `search_tsv` keeps its English rules.
CREATE INDEX memories_indonesian_idx ON memories
    USING gin (to_tsvector('indonesian', title || ' ' || summary || ' ' || reason));
