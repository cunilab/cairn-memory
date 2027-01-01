-- Who reads what. PostgreSQL decides it for each row, so a filter that the server forgot shows nothing.
-- So far the two logins can only read. What a request may change comes with the next file.
-- Every name in a function or rule below is looked up now, when this file runs, and never again. So the schema can have
-- any name, and nobody can put a table of their own in the way.

-- 1. TWO LOGINS: one for every request, one for work in the background. They count for the whole database server, so
-- another schema or database may have made them already. Nobody can sign in with them before they get a password.
DO $$ DECLARE login text; BEGIN
  FOREACH login IN ARRAY ARRAY['cairn_app','cairn_jobs'] LOOP
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = login) THEN
      BEGIN EXECUTE format('CREATE ROLE %I LOGIN', login);
      EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END;   -- made by another database in this moment
    END IF;
    IF EXISTS (SELECT 1 FROM pg_roles r WHERE rolname = login AND (rolsuper OR rolbypassrls OR rolcreaterole OR rolreplication
                 OR EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member = r.oid))) THEN
      RAISE EXCEPTION 'the login % has rights that go around the access rules', login; END IF;
    EXECUTE format('GRANT USAGE ON SCHEMA %I TO %I', current_schema(), login);
  END LOOP;
END $$;

-- 2. WHO ASKS, AND WHO SEES THE ANSWER. The server says it in every transaction:
--    cairn.account   the account of the device key or browser session
--    cairn.audience  'alone' when one person sees the answer, 'group' when others see it too
--    cairn.person    who speaks: the account itself, or empty when somebody else speaks
--    cairn.chat      the space of the chat or mail thread. Empty outside one
--    cairn.session   the session
--    cairn.app       'yes' for a request of the app
-- Without the first two, nothing can be read.
CREATE FUNCTION ctx(name text) RETURNS text LANGUAGE sql STABLE
  RETURN nullif(current_setting('cairn.' || name, true), '');

-- The account that asks, as long as it is open
CREATE FUNCTION asker() RETURNS text LANGUAGE sql STABLE SECURITY DEFINER
  RETURN (SELECT person_id FROM accounts WHERE person_id = ctx('account') AND ctx('audience') IN ('alone','group')
                                           AND status = 'active' AND closed_at IS NULL);

-- The same, but only when this person speaks and nobody else sees the answer
CREATE FUNCTION me() RETURNS text LANGUAGE sql STABLE
  RETURN CASE WHEN ctx('audience') = 'alone' AND ctx('person') = ctx('account') THEN asker() END;

-- These lists are worked out once for each query. All but this chat are empty when I'm not alone
CREATE FUNCTION my_projects() RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  SELECT project_id FROM project_members WHERE person_id = (SELECT me())
  EXCEPT SELECT project_id FROM project_removed WHERE person_id = (SELECT me()) AND back_at IS NULL;
END;

CREATE FUNCTION readable_spaces() RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  SELECT space_id FROM spaces
   WHERE (space_id = ctx('chat') AND chat_account = (SELECT asker()))       -- this chat, whoever speaks
      OR person_id = (SELECT me())
      OR (kind = 'library' AND (SELECT me()) IS NOT NULL)
      OR project_id IN (SELECT my_projects())
      OR team_id IN (SELECT team_id FROM projects WHERE project_id IN (SELECT my_projects()));
END;

-- In the app: the chats and mailboxes where my agent works
CREATE FUNCTION my_chats() RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  SELECT space_id FROM spaces WHERE chat_account = (SELECT me()) AND ctx('app') = 'yes' AND ctx('chat') IS NULL;
END;

-- What carries a file and reached one of them: I find it from everywhere
CREATE FUNCTION my_files() RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  SELECT DISTINCT code FROM item_files JOIN items USING (code) JOIN spaces USING (space_id)
   WHERE chat_account = (SELECT me());
END;

-- 3. A MEMORY
CREATE POLICY readable ON items FOR SELECT TO cairn_app USING (space_id = ANY (ARRAY(SELECT readable_spaces())));
-- In the app I also see what I said in a chat, and nothing of what others said there
CREATE POLICY my_words ON items FOR SELECT TO cairn_app
  USING (other_speaker IS NULL AND saved_by = (SELECT me()) AND space_id = ANY (ARRAY(SELECT my_chats())));
CREATE POLICY my_files ON items FOR SELECT TO cairn_app USING (code = ANY (ARRAY(SELECT my_files())));

-- The ones whose project I know, too. In the library, nobody else learns where a lesson was born or who had it in hand.
-- A view, because it runs with the rights of its owner: `cairn_app` may not read `born_in`
CREATE VIEW near_items WITH (security_barrier) AS
  SELECT code FROM items
   WHERE (space_id = ANY (ARRAY(SELECT readable_spaces())) OR code = ANY (ARRAY(SELECT my_files()))
          OR (other_speaker IS NULL AND space_id = ANY (ARRAY(SELECT my_chats()))))
     AND (born_in IS NULL OR saved_by = (SELECT me()) OR born_in = ANY (ARRAY(SELECT my_projects())));

-- What hangs on a memory follows it. A rule that reads `items` gets only the ones that may be read
CREATE POLICY follows ON item_vectors FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_vectors.code));
-- What people searched for can name something private, so learned search words of a library lesson stay with its project
CREATE POLICY follows ON item_asks FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_asks.code)
     AND (kind <> 'learned' OR EXISTS (SELECT 1 FROM near_items n WHERE n.code = item_asks.code)));
CREATE POLICY follows ON item_held FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_held.code));
CREATE POLICY follows ON item_files FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_files.code));
CREATE POLICY follows ON item_rests FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_rests.code)
     AND EXISTS (SELECT 1 FROM items i WHERE i.code = item_rests.on_code));
CREATE POLICY follows ON pairs FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = pairs.older)
     AND EXISTS (SELECT 1 FROM items i WHERE i.code = pairs.newer));
CREATE POLICY follows ON item_names FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_names.code)
     AND (kind <> 'file' OR EXISTS (SELECT 1 FROM near_items n WHERE n.code = item_names.code)));

CREATE POLICY near ON item_checks FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM near_items n WHERE n.code = item_checks.code));
CREATE POLICY near ON item_source FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM near_items n WHERE n.code = item_source.code));
CREATE POLICY near ON item_origin FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM near_items n WHERE n.code = item_origin.code));
CREATE POLICY near ON item_log FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM near_items n WHERE n.code = item_log.code));

-- 4. FILES. Hash and size are seen only once the bytes have arrived, so a guessed hash opens nothing
CREATE POLICY arrived ON files FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM item_files f WHERE f.hash = files.hash AND f.proven_at IS NOT NULL AND f.blanked_at IS NULL));
-- The name of a chat or a sender is for the one whose agent was there. A project's name is for its members
CREATE POLICY was_there ON item_from FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code = item_from.code AND i.saved_by = (SELECT me()))
      OR (project_id = ANY (ARRAY(SELECT my_projects())) AND EXISTS (SELECT 1 FROM items i WHERE i.code = item_from.code)));
CREATE POLICY mine ON file_uses FOR SELECT TO cairn_app
  USING (person_id = (SELECT me()) AND project_id = ANY (ARRAY(SELECT my_projects()))
     AND EXISTS (SELECT 1 FROM items i WHERE i.code = file_uses.code));

-- 5. PROJECTS, and what was learned in them
CREATE POLICY readable ON spaces FOR SELECT TO cairn_app USING (space_id = ANY (ARRAY(SELECT readable_spaces())));
CREATE POLICY readable ON teams  FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM spaces s WHERE s.team_id = teams.team_id));
DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['projects','project_members','project_removed','project_stack','project_runs','errors','error_ends'] LOOP
    EXECUTE format('CREATE POLICY members ON %I FOR SELECT TO cairn_app
                    USING (project_id = ANY (ARRAY(SELECT my_projects())))', t);
  END LOOP;
END $$;
-- A subject can be the name of a person, of a private package or of a plan
CREATE POLICY known ON subjects FOR SELECT TO cairn_app
  USING ((SELECT asker()) IS NOT NULL AND (public
      OR EXISTS (SELECT 1 FROM items i WHERE i.about = subjects.subject)
      OR EXISTS (SELECT 1 FROM project_stack k WHERE k.subject = subjects.subject)));

-- 6. WORK, and what a session did
CREATE POLICY mine ON works FOR SELECT TO cairn_app
  USING (person_id = (SELECT me()) OR (shared AND project_id = ANY (ARRAY(SELECT my_projects()))));
-- Shared work shows how it stood since it is shared, not what I wrote before
CREATE POLICY mine ON work_log FOR SELECT TO cairn_app
  USING (EXISTS (SELECT 1 FROM works w WHERE w.code = work_log.code
                  AND (w.person_id = (SELECT me()) OR (work_log.was->>'shared')::boolean)));
CREATE POLICY mine ON person_days FOR SELECT TO cairn_app USING (person_id = (SELECT me()));
DO $$ DECLARE t text; BEGIN        -- in a chat only this session, from everywhere else all of mine
  FOREACH t IN ARRAY ARRAY['deliveries','sessions','observations','hook_brief_stages','lookup_log'] LOOP
    EXECUTE format('CREATE POLICY mine ON %I FOR SELECT TO cairn_app
                    USING (person_id = (SELECT asker()) AND (session_id = ctx(''session'')
                           OR (ctx(''chat'') IS NULL AND (SELECT me()) IS NOT NULL)))', t);
  END LOOP;
END $$;

-- 7. BACKGROUND WORK reads the text of everybody, but not who said or saved it
DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['items','item_vectors','deliveries','observations'] LOOP
    EXECUTE format('CREATE POLICY jobs ON %I FOR SELECT TO cairn_jobs USING (true)', t);
  END LOOP;
END $$;
GRANT SELECT (code, state, answer, topic, more, said, proof, until, counts_to, created_at) ON items TO cairn_jobs;
GRANT SELECT ON item_vectors TO cairn_jobs;
GRANT SELECT (at) ON deliveries TO cairn_jobs;
GRANT SELECT (content, expires_at) ON observations TO cairn_jobs;

-- 8. RIGHTS. All columns of a memory but where it was born
GRANT SELECT (code, old_id, space_id, only_project, rule, stop, answer, topic, more, instead_of, proof, said, said_by, rule_from,
  for_role, heard_from, other_speaker, about, about_version, general, state, state_reason, replaced_by, replaces_code, on_branch,
  until, counts_from, counts_to, saved_by, device_id, agent, session_id, answer_hash, created_at, words) ON items TO cairn_app;
GRANT SELECT (code, worked, failed, version, at) ON item_held TO cairn_app;    -- how often it worked, not where
GRANT SELECT ON near_items, item_vectors, item_asks, item_files, item_rests, pairs, item_names, item_checks, item_source, item_origin,
  item_log, files, item_from, file_uses, spaces, teams, projects, project_members, project_removed, project_stack,
  project_runs, errors, error_ends, subjects, works, work_log, person_days, deliveries, sessions, observations,
  hook_brief_stages, lookup_log TO cairn_app;
GRANT SELECT ON help_days, repairs TO cairn_app;   -- numbers of the whole server, and faults without the text of a memory

-- 9. NOTHING ELSE. A table without a rule shows no row, whatever rights a login gets later
DO $$ DECLARE t regclass; f regprocedure; BEGIN
  FOR t IN SELECT oid FROM pg_class WHERE relnamespace = current_schema()::regnamespace AND relkind = 'r'
            AND relname NOT IN ('help_days','repairs') LOOP
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', t);
  END LOOP;
  FOR f IN SELECT unnest(ARRAY['ctx(text)','asker()','me()','my_projects()','readable_spaces()','my_chats()','my_files()']) LOOP
    EXECUTE format('REVOKE EXECUTE ON FUNCTION %s FROM PUBLIC', f);
    EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO cairn_app', f);
  END LOOP;
END $$;
