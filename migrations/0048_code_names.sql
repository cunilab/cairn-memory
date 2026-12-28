-- Explicit search. Reads may continue while PostgreSQL builds the index.
-- SQL-standard function bodies bind their references in this Cairn schema at creation.
CREATE FUNCTION cairn_code_tokens(document text, fields jsonb)
RETURNS TABLE (name text, parts text[])
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
BEGIN ATOMIC
    -- Every dot piece stays: in `api.claimJob` or `server.max_connections` the last one is the
    -- member, not a file extension.
    SELECT lower(token), regexp_split_to_array(
        lower(regexp_replace(
            regexp_replace(filename, '([A-Z])([A-Z][a-z])', '\1 \2', 'g'),
            '([a-z0-9])([A-Z])', '\1 \2', 'g')),
        '[_ .-]+'
    ) || CASE WHEN filename ~ '[.][A-Za-z]' THEN ARRAY[lower(filename)] ELSE '{}' END
    FROM (
        SELECT document AS text
        UNION ALL
        SELECT value #>> '{}'
        FROM jsonb_path_query(fields, 'strict $.** ? (@.type() == "string")') AS strings(value)
    ) AS content
    CROSS JOIN LATERAL regexp_matches(
        content.text COLLATE "C", '([A-Za-z0-9_/][A-Za-z0-9_/.-]*)', 'g'
    ) AS matches(span)
    CROSS JOIN LATERAL (SELECT rtrim(span[1], '.-') COLLATE "C" AS token) AS raw
    CROSS JOIN LATERAL (SELECT regexp_replace(token, '^.*/', '') AS filename) AS file
    WHERE token ~ '[/_]|[.][A-Za-z]|[a-z0-9][A-Z]|[A-Z]{2}[a-z]';
END;

CREATE FUNCTION cairn_code_names(document text, fields jsonb) RETURNS text[]
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
BEGIN ATOMIC
    SELECT ARRAY(
        SELECT DISTINCT key COLLATE "C"
        FROM cairn_code_tokens(document, fields) AS tokens
        CROSS JOIN LATERAL (
            SELECT 'name:' || tokens.name AS key
            UNION ALL
            SELECT 'part:' || part FROM unnest(tokens.parts) AS part WHERE length(part) >= 2
        ) AS keys
        -- A query is at most 240 bytes, so a longer key can never be asked for. PostgreSQL
        -- refuses an index key near 2.7 KB, which would fail the save and this migration.
        WHERE octet_length(key) <= 245
        ORDER BY key COLLATE "C"
    );
END;

CREATE INDEX memories_code_names_idx ON memories USING gin (
    cairn_code_names(title || ' ' || summary || ' ' || reason || ' ' || detail, fields) COLLATE "C"
);
