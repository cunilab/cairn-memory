-- Notes and suggested changes on skills and agent instructions (0.1.25). Additive: a 0.1.24
-- server ignores both tables. A target is a skill id, or `instruction:session|stop|chat` with the
-- project id when the text is one project's.

CREATE TABLE text_notes (
    note_id    text PRIMARY KEY,
    target     text NOT NULL,
    project_id text REFERENCES projects ON DELETE CASCADE,
    version    integer NOT NULL,
    -- Instructions only: a new server can change the built-in text without a new version.
    text_hash  text NOT NULL,
    person_id  text REFERENCES accounts ON DELETE SET NULL,
    device_id  text,
    session_id text,
    vote       text NOT NULL CHECK (vote IN ('helpful', 'wrong')),
    note       text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
-- A repeat of the same text by the same session is one row.
CREATE UNIQUE INDEX text_notes_once_idx ON text_notes
    (target, coalesce(project_id, ''), version, text_hash, person_id,
     coalesce(session_id, device_id, ''), md5(note));

CREATE TABLE text_suggestions (
    suggestion_id text PRIMARY KEY,
    target        text NOT NULL,
    project_id    text REFERENCES projects ON DELETE CASCADE,
    base_version  integer NOT NULL,
    -- False when the client could not say which version it read; base_version is then the one it met.
    base_known    boolean NOT NULL DEFAULT true,
    base_hash     text NOT NULL,
    author_id     text REFERENCES accounts ON DELETE SET NULL,
    device_id     text,
    -- Skills only.
    title         text,
    description   text,
    body          text NOT NULL,
    change_note   text NOT NULL,
    status        text NOT NULL DEFAULT 'open'
                  CHECK (status IN ('open', 'accepted', 'refused', 'replaced')),
    reason        text,
    created_at    timestamptz NOT NULL DEFAULT now(),
    decided_by    text REFERENCES accounts ON DELETE SET NULL,
    decided_at    timestamptz
);
CREATE UNIQUE INDEX text_suggestions_open_idx ON text_suggestions
    (target, coalesce(project_id, ''), author_id) WHERE status = 'open';
CREATE INDEX text_suggestions_target_idx ON text_suggestions (target, created_at DESC);

-- Earlier instruction texts are read from the audit log.
CREATE INDEX audit_events_instruction_idx ON audit_events (subject_id, created_at)
    WHERE action = 'agent_instructions_changed';
