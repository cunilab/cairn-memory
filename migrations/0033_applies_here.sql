-- 0.1.16: where a personal memory applies. True keeps it to the project or chat it was saved in;
-- personal rules and preferences apply everywhere.
ALTER TABLE memories ADD COLUMN applies_here boolean NOT NULL DEFAULT false;
UPDATE memories SET applies_here = true
 WHERE scope = 'personal' AND (project_id IS NOT NULL OR chat_id_hash IS NOT NULL)
   AND kind NOT IN ('rule','preference');
