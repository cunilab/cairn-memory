CREATE SEQUENCE hook_writer_epoch_seq;

ALTER TABLE devices
    ADD COLUMN hook_installation_epoch bigint,
    ADD COLUMN hook_installation_hash text;

CREATE TABLE hook_streams (
    person_id text NOT NULL REFERENCES accounts,
    session_id text NOT NULL,
    device_id text NOT NULL REFERENCES devices,
    installation_epoch bigint NOT NULL,
    writer_epoch bigint NOT NULL DEFAULT nextval('hook_writer_epoch_seq'),
    committed_through bigint NOT NULL DEFAULT 0,
    compacted_through bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (person_id, session_id)
);

CREATE TABLE hook_receipts (
    person_id text NOT NULL,
    session_id text NOT NULL,
    sequence bigint NOT NULL CHECK (sequence > 0),
    transport_id text NOT NULL,
    digest text NOT NULL,
    outcome jsonb NOT NULL,
    project_id text,
    close_id text,
    PRIMARY KEY (person_id, session_id, sequence),
    FOREIGN KEY (person_id, session_id) REFERENCES hook_streams,
    UNIQUE (person_id, session_id, transport_id),
    UNIQUE (person_id, session_id, close_id)
);

CREATE TABLE hook_brief_stages (
    person_id text NOT NULL REFERENCES accounts,
    device_id text NOT NULL REFERENCES devices,
    session_id text NOT NULL,
    callback_chain text NOT NULL,
    scope_key text NOT NULL,
    observation_id text NOT NULL UNIQUE,
    brief_at timestamptz,
    context jsonb NOT NULL,
    recent_files text[] NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (person_id, device_id, session_id, callback_chain, scope_key)
);
CREATE INDEX hook_brief_stages_expiry_idx ON hook_brief_stages (expires_at);
