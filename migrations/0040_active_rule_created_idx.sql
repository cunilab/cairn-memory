-- New-rule updates ask for active rules newer than a session's cursor. On 100,000 memories this
-- turns a scan of a wide index into a probe of the 10,000 rules (0.1 ms instead of 21-28 ms).
CREATE INDEX memories_active_rule_created_idx ON memories (created_at DESC)
    WHERE kind = 'rule' AND status = 'active';
