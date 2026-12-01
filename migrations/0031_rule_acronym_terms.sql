-- 0.1.16: existing rules get their acronyms as key terms (new saves derive them in prepare.rs).
INSERT INTO entities (memory_id, kind, name)
SELECT DISTINCT m.memory_id, 'term', lower(t.word[1])
  FROM memories m
 CROSS JOIN LATERAL regexp_matches(m.title || ' ' || m.summary, '\m([A-Z0-9]{3,12})\M', 'g') AS t(word)
 WHERE m.kind = 'rule' AND t.word[1] ~ '[A-Z]'
ON CONFLICT DO NOTHING;
