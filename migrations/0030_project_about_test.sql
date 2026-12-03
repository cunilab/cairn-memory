-- 0.1.16: a one-line description of the project, set by a member through `cairn init --about`,
-- and a test flag that follows the project's name ("E2E ..." names are test projects).
ALTER TABLE projects
    ADD COLUMN about text NOT NULL DEFAULT '',
    ADD COLUMN is_test boolean GENERATED ALWAYS AS (name LIKE 'E2E %') STORED;
