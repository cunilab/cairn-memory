-- 0.1.16: a `status` kind for plans, checklists and progress. The newest status of a place
-- supersedes the older ones (crates/store/src/memory.rs).
ALTER TABLE memories DROP CONSTRAINT memories_kind_check, ADD CONSTRAINT memories_kind_check CHECK (kind IN ('decision','rule','gotcha','procedure','fact','preference','note','handoff','status'));
