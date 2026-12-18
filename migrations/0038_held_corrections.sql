-- Keep a worker's proposed correction separate until a person or normal save accepts it.
ALTER TABLE memories
    ADD COLUMN held_supersedes text,
    ADD COLUMN held_contradicts text,
    ADD COLUMN held_identity_hash text;
