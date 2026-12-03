-- A search hit is seen. fetched stays the use count.
ALTER TABLE usage ADD COLUMN seen integer NOT NULL DEFAULT 0;
