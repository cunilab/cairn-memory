-- Request metadata is recorded once on a new save. NULL denotes unknown historical metadata.
ALTER TABLE memories
    ADD COLUMN save_agent text,
    ADD COLUMN save_client_kind text,
    ADD COLUMN save_chat_kind text;
