-- What a request may change. A rule for writing says FOR INSERT or FOR UPDATE and never FOR ALL, because rules add up
-- and that one would open reading again. No login can delete or rewrite, and the database writes down each change itself.
-- More of the context, see 0003:
--    cairn.origin    empty for a session of the person, 'worker' for an agent that another agent started,
--                    'automation' for a script or CI
--    cairn.device    the computer the request came from

-- plpgsql looks names up when it runs. So each function below remembers this path, with temporary tables last
SELECT set_config('search_path', quote_ident(current_schema()) || ', public, pg_temp', true);

-- 1. WHERE I MAY WRITE: wherever I may read, but the library, which fills itself
CREATE FUNCTION writable_spaces() RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  SELECT space_id FROM spaces WHERE space_id IN (SELECT readable_spaces()) AND kind <> 'library';
END;
CREATE FUNCTION is_admin() RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  RETURN EXISTS (SELECT 1 FROM accounts WHERE person_id = (SELECT me()) AND accounts.is_admin);

-- 2. A MEMORY. Nobody signs for another, and what an agent tells its worker isn't the person's word
CREATE POLICY add ON items FOR INSERT TO cairn_app WITH CHECK (
  space_id = ANY (ARRAY(SELECT writable_spaces())) AND saved_by = (SELECT asker())
  AND (state = 'waiting' OR (state = 'current' AND ctx('origin') IS DISTINCT FROM 'automation'))
  AND (ctx('person') = ctx('account') OR other_speaker IS NOT NULL)
  AND (said_by IS NULL OR (said_by = ctx('account') AND ctx('person') = ctx('account') AND ctx('origin') IS NULL))
  AND (heard_from <> 'person' OR said_by IS NOT NULL)
  AND (only_project IS NULL OR only_project = ANY (ARRAY(SELECT my_projects())))
  AND (born_in IS NULL OR born_in = ANY (ARRAY(SELECT my_projects()))));
-- In the library only its writer and the administrator. In the app also my own words in my chats
CREATE POLICY change ON items FOR UPDATE TO cairn_app USING (
  space_id = ANY (ARRAY(SELECT writable_spaces()))
  OR (other_speaker IS NULL AND saved_by = (SELECT me()) AND space_id = ANY (ARRAY(SELECT my_chats())))
  OR (space_id = ANY (ARRAY(SELECT readable_spaces())) AND (saved_by = (SELECT me()) OR (SELECT is_admin()))));

-- What hangs on a memory is added by whoever may write where it is
DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['item_checks','item_names','item_asks','item_rests'] LOOP
    EXECUTE format('CREATE POLICY add ON %1$I FOR INSERT TO cairn_app WITH CHECK (EXISTS (SELECT 1 FROM items i
      WHERE i.code = %1$I.code AND i.space_id = ANY (ARRAY(SELECT writable_spaces()))) %2$s)', t,
      CASE t WHEN 'item_rests' THEN 'AND EXISTS (SELECT 1 FROM items i WHERE i.code = item_rests.on_code)'
             WHEN 'item_asks' THEN 'AND kind <> ''copied''' ELSE '' END);
  END LOOP;
  FOREACH t IN ARRAY ARRAY['item_checks','item_rests'] LOOP     -- the result of a check, and a reason that still holds
    EXECUTE format('CREATE POLICY change ON %1$I FOR UPDATE TO cairn_app USING (EXISTS (SELECT 1 FROM items i
      WHERE i.code = %1$I.code AND i.space_id = ANY (ARRAY(SELECT writable_spaces()))))', t);
  END LOOP;
END $$;
-- A warning came, and the command ran anyway in this session
CREATE POLICY add ON item_alarms FOR INSERT TO cairn_app
  WITH CHECK (session_id = ctx('session') AND EXISTS (SELECT 1 FROM items i WHERE i.code = item_alarms.code));
CREATE POLICY add ON pairs FOR INSERT TO cairn_app WITH CHECK (
  (settled_by IS NULL OR settled_by = (SELECT asker()))
  AND EXISTS (SELECT 1 FROM items i WHERE i.code = older) AND EXISTS (SELECT 1 FROM items i WHERE i.code = newer)
  AND EXISTS (SELECT 1 FROM items i WHERE i.code IN (older, newer) AND i.space_id = ANY (ARRAY(SELECT writable_spaces()))));
CREATE POLICY change ON pairs FOR UPDATE TO cairn_app
  USING (EXISTS (SELECT 1 FROM items i WHERE i.code IN (older, newer) AND i.space_id = ANY (ARRAY(SELECT writable_spaces()))))
  WITH CHECK (settled_by IS NULL OR settled_by = (SELECT asker()));

-- What a program of 0.1 saved stays beside it in its own form, under the ID that the way back gives it
CREATE POLICY add ON item_origin FOR INSERT TO cairn_app WITH CHECK (old_id = 'mem_v2_' || code
  AND EXISTS (SELECT 1 FROM items i WHERE i.code = item_origin.code AND i.saved_by = (SELECT asker())
               AND i.space_id = ANY (ARRAY(SELECT writable_spaces()))));
-- Where a memory came from, by whoever saved it. A use of a file, in my name
CREATE POLICY add ON item_from FOR INSERT TO cairn_app WITH CHECK (
  (project_id IS NULL OR project_id = ANY (ARRAY(SELECT my_projects())))
  AND EXISTS (SELECT 1 FROM items i WHERE i.code = item_from.code AND i.saved_by = (SELECT asker())
               AND i.space_id = ANY (ARRAY(SELECT writable_spaces()))));
CREATE POLICY add ON file_uses FOR INSERT TO cairn_app WITH CHECK (person_id = (SELECT me())
  AND project_id = ANY (ARRAY(SELECT my_projects())) AND EXISTS (SELECT 1 FROM items i WHERE i.code = file_uses.code));
CREATE POLICY change ON file_uses FOR UPDATE TO cairn_app USING (person_id = (SELECT me()));

-- 3. WORK. A worker changes only the work of a worker, and a script none
CREATE POLICY add ON works FOR INSERT TO cairn_app WITH CHECK (
  person_id = (SELECT me()) AND (project_id IS NULL OR project_id = ANY (ARRAY(SELECT my_projects())))
  AND ctx('origin') IS DISTINCT FROM 'automation' AND worker = (ctx('origin') IS NOT NULL));
CREATE POLICY change ON works FOR UPDATE TO cairn_app USING (
  person_id = (SELECT me()) AND (ctx('origin') IS NULL OR (ctx('origin') = 'worker' AND worker)));

-- 4. WHAT A SESSION DID, AND WHAT WAS LEARNED FROM ITS COMMANDS
CREATE POLICY add ON deliveries FOR INSERT TO cairn_app WITH CHECK (person_id = (SELECT asker())
  AND session_id = ctx('session') AND EXISTS (SELECT 1 FROM items i WHERE i.code = deliveries.code));
CREATE POLICY change ON deliveries FOR UPDATE TO cairn_app USING (person_id = (SELECT asker()) AND session_id = ctx('session'));
CREATE POLICY add ON person_days FOR INSERT TO cairn_app WITH CHECK (person_id = (SELECT me()));
CREATE POLICY change ON person_days FOR UPDATE TO cairn_app USING (person_id = (SELECT me()));
DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['errors','project_runs','project_stack'] LOOP
    EXECUTE format('CREATE POLICY add ON %I FOR INSERT TO cairn_app WITH CHECK (project_id = ANY (ARRAY(SELECT my_projects())))', t);
  END LOOP;
  FOREACH t IN ARRAY ARRAY['project_runs','project_stack'] LOOP
    EXECUTE format('CREATE POLICY change ON %I FOR UPDATE TO cairn_app USING (project_id = ANY (ARRAY(SELECT my_projects())))', t);
  END LOOP;
END $$;
CREATE POLICY add ON error_ends FOR INSERT TO cairn_app
  WITH CHECK (person_id = (SELECT me()) AND project_id = ANY (ARRAY(SELECT my_projects())));
CREATE POLICY change ON error_ends FOR UPDATE TO cairn_app USING (person_id = (SELECT me()));
CREATE POLICY add ON subjects FOR INSERT TO cairn_app WITH CHECK ((SELECT asker()) IS NOT NULL);

-- 5. WHAT THE DATABASE WATCHES OVER, whoever writes
CREATE FUNCTION guard_item() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE wide CONSTANT jsonb := '{"me":1,"chat":1,"project":2,"team":3,"library":4}';
  was items := CASE WHEN TG_OP = 'UPDATE' THEN OLD END; here text; there spaces;
BEGIN
  IF NEW.replaced_by IS DISTINCT FROM was.replaced_by AND NEW.replaced_by IS NOT NULL THEN
    SELECT s.* INTO there FROM items i JOIN spaces s USING (space_id) WHERE i.code = NEW.replaced_by;
    IF ctx('account') IS NOT NULL AND there.space_id NOT IN (SELECT readable_spaces()) THEN RAISE EXCEPTION 'not_found'; END IF;
    SELECT kind INTO here FROM spaces WHERE space_id = NEW.space_id;
    IF there.space_id <> NEW.space_id AND (wide->>there.kind)::int <= (wide->>here)::int THEN   -- a private one
      RAISE EXCEPTION 'other_space'; END IF;                                                    -- can't take a fact from the team
  END IF;
  IF TG_OP = 'INSERT' AND NEW.rule_from IS NOT NULL AND NOT EXISTS (         -- without a person a rule changes only when
       SELECT 1 FROM items o JOIN item_checks c USING (code)                  -- the file that proved it has changed
        WHERE o.code = NEW.rule_from AND o.rule AND NOT o.stop AND o.space_id = NEW.space_id AND c.last_result = 'broken') THEN
    RAISE EXCEPTION 'needs_person'; END IF;
  IF TG_OP = 'UPDATE' AND NEW.for_role IS DISTINCT FROM OLD.for_role THEN    -- who a rule is for: only the person says it
    IF ctx('origin') IS NOT NULL OR ctx('person') IS DISTINCT FROM ctx('account') THEN RAISE EXCEPTION 'needs_person'; END IF;
    INSERT INTO item_log (code, from_state, to_state, reason, person_id, device_id)
    VALUES (NEW.code, OLD.state, NEW.state, 'for ' || coalesce(NEW.for_role, 'everybody'), ctx('person'), ctx('device'));
  END IF;
  IF NEW.state IS DISTINCT FROM was.state THEN
    INSERT INTO item_log (code, from_state, to_state, reason, person_id, device_id)
    VALUES (NEW.code, was.state, NEW.state, NEW.state_reason, coalesce(ctx('person'), ctx('account')), ctx('device'));
  END IF;
  RETURN NULL;
END $$;
CREATE TRIGGER guard AFTER INSERT OR UPDATE ON items FOR EACH ROW EXECUTE FUNCTION guard_item();

-- At most 3 search words from the agent that saves, 5 that Cairn learned, and 5 copied ones
CREATE FUNCTION few_asks() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  PERFORM 1 FROM items WHERE code = NEW.code FOR UPDATE;                     -- two agents at once can't pass the limit
  SELECT count(*) + 1 INTO NEW.n FROM item_asks WHERE code = NEW.code AND kind = NEW.kind;
  IF NEW.n > (CASE NEW.kind WHEN 'saved' THEN 3 ELSE 5 END) THEN RAISE EXCEPTION 'enough_asks'; END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER few_asks BEFORE INSERT ON item_asks FOR EACH ROW EXECUTE FUNCTION few_asks();

-- Text from outside gets no power later either. Only a check that holds in a real file makes it work, and never words of another speaker
CREATE FUNCTION keep_outside() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  IF NEW.heard_from <> OLD.heard_from AND NEW.heard_from <> 'outside' AND NOT (
       OLD.heard_from = 'outside' AND NEW.heard_from = 'work' AND OLD.other_speaker IS NULL
       AND EXISTS (SELECT 1 FROM item_checks WHERE code = OLD.code AND last_result = 'holds')) THEN
    RAISE EXCEPTION 'from_outside'; END IF;
  IF NEW.state = 'replaced' AND OLD.state <> 'replaced' AND OLD.heard_from <> 'outside' AND OLD.said_by IS NOT NULL
     AND EXISTS (SELECT 1 FROM items WHERE code = NEW.replaced_by AND heard_from = 'outside') THEN
    RAISE EXCEPTION 'from_outside'; END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER outside BEFORE UPDATE ON items FOR EACH ROW EXECUTE FUNCTION keep_outside();
-- A memory that rests on outside text is outside text too, however it is worded. A person's own words keep their weight
CREATE FUNCTION rests_outside() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  UPDATE items SET heard_from = 'outside' WHERE code = NEW.code AND heard_from = 'work'
     AND EXISTS (SELECT 1 FROM items WHERE code = NEW.on_code AND heard_from = 'outside');
  RETURN NULL;
END $$;
CREATE TRIGGER outside AFTER INSERT ON item_rests FOR EACH ROW WHEN (NEW.kind = 'because') EXECUTE FUNCTION rests_outside();

-- A copy keeps the weight of its source. Something private reaches a project or a team only with the person's own words,
-- and nothing leaves client work
CREATE FUNCTION guard_copy() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE source items; was text; shut boolean; goes text;
BEGIN
  SELECT * INTO source FROM items WHERE code = NEW.copy_of
     AND (ctx('account') IS NULL OR space_id IN (SELECT readable_spaces()) OR code IN (SELECT my_files()));
  IF NOT FOUND THEN RAISE EXCEPTION 'not_found'; END IF;
  SELECT s.kind, coalesce(p.closed, false) INTO was, shut FROM spaces s LEFT JOIN projects p USING (project_id) WHERE s.space_id = source.space_id;
  SELECT s.kind INTO goes FROM items i JOIN spaces s USING (space_id) WHERE i.code = NEW.code AND i.space_id <> source.space_id;
  IF goes IS NOT NULL AND shut THEN RAISE EXCEPTION 'closed_project'; END IF;
  IF was IN ('me','chat') AND goes IN ('project','team') AND (NEW.said IS NULL OR ctx('origin') IS NOT NULL
       OR ctx('person') IS DISTINCT FROM ctx('account')) THEN RAISE EXCEPTION 'needs_person'; END IF;
  IF source.heard_from = 'outside' THEN UPDATE items SET heard_from = 'outside' WHERE code = NEW.code; END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER guard BEFORE INSERT ON item_from FOR EACH ROW WHEN (NEW.copy_of IS NOT NULL) EXECUTE FUNCTION guard_copy();

-- A lesson that travels is bare. `general` never changes, so it is enough to look when a file comes
CREATE FUNCTION no_file_travels() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  IF (SELECT general FROM items WHERE code = NEW.code) THEN RAISE EXCEPTION 'general_has_no_file'; END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER guard BEFORE INSERT ON item_files FOR EACH ROW EXECUTE FUNCTION no_file_travels();

-- Whoever was removed from a project doesn't get back in by working there, also not through code of 0.1
CREATE FUNCTION stay_out() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  RETURN CASE WHEN EXISTS (SELECT 1 FROM project_removed WHERE project_id = NEW.project_id AND person_id = NEW.person_id
                              AND back_at IS NULL) THEN NULL ELSE NEW END;
END $$;
CREATE TRIGGER stay_out BEFORE INSERT ON project_members FOR EACH ROW EXECUTE FUNCTION stay_out();

-- The sign-in reads the status, also in 0.1. Since when it is closed is for the lists
CREATE FUNCTION closed_since() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  NEW.closed_at := CASE WHEN NEW.status <> 'active' THEN coalesce(OLD.closed_at, now()) END;
  RETURN NEW;
END $$;
CREATE TRIGGER closed_since BEFORE UPDATE OF status ON accounts FOR EACH ROW EXECUTE FUNCTION closed_since();

-- 6. BACKGROUND WORK: vectors, the end date of a memory, and the list of what was shown after 7 days
CREATE POLICY jobs_add ON item_vectors FOR INSERT TO cairn_jobs WITH CHECK (true);
CREATE POLICY jobs_change ON item_vectors FOR UPDATE TO cairn_jobs USING (true);
CREATE POLICY jobs_end ON items FOR UPDATE TO cairn_jobs USING (until IS NOT NULL AND state IN ('current','waiting','disputed'))
  WITH CHECK (state = 'retired' AND state_reason = 'until');
CREATE POLICY jobs_clean ON deliveries FOR DELETE TO cairn_jobs USING (at < now() - interval '7 days');
GRANT INSERT, UPDATE ON item_vectors TO cairn_jobs;
GRANT UPDATE (state, state_reason, counts_to) ON items TO cairn_jobs;
GRANT DELETE ON deliveries TO cairn_jobs;

-- 7. RIGHTS. No words, no dates and no writer can be changed, and none of 0.1's fields set
GRANT INSERT (code, space_id, only_project, rule, stop, answer, topic, more, instead_of, proof, said, said_by, rule_from, for_role,
  heard_from, other_speaker, about, about_version, general, born_in, state, state_reason, replaces_code, on_branch, until,
  saved_by, device_id, agent, session_id, answer_hash) ON items TO cairn_app;
GRANT UPDATE (state, state_reason, replaced_by, replaces_code, on_branch, counts_to, heard_from, for_role) ON items TO cairn_app;
GRANT INSERT ON item_checks, item_origin, item_names, item_asks, item_rests, item_alarms, pairs, item_from, file_uses, subjects, project_stack,
  works, deliveries, person_days, help_days, errors, error_ends, project_runs TO cairn_app;
GRANT UPDATE (held_commit, last_result, last_branch, last_at) ON item_checks TO cairn_app;
GRANT UPDATE (looked_at) ON item_rests TO cairn_app;
GRANT UPDATE (state, choice, settled_by, settled_at) ON pairs TO cairn_app;
GRANT UPDATE (at, told_of) ON file_uses TO cairn_app;
GRANT UPDATE (version, seen_at) ON project_stack TO cairn_app;
GRANT UPDATE (goal, next, done, open, dead_end, state, shared, by_itself, updated_at) ON works TO cairn_app;
GRANT UPDATE (shown, reason) ON deliveries TO cairn_app;
GRANT UPDATE (shown, warned, avoided, came_back, had_to_search, said_wrong) ON person_days TO cairn_app;
GRANT UPDATE (shown, shown_ok, held, held_ok, shown_steps, held_steps) ON help_days TO cairn_app;
GRANT UPDATE (how, steps, commands, files, at) ON error_ends TO cairn_app;
GRANT UPDATE (sessions, last_session, bytes, last_at) ON project_runs TO cairn_app;

DO $$ DECLARE f text; BEGIN       -- nobody calls a function that isn't named for them
  FOREACH f IN ARRAY ARRAY['writable_spaces()','is_admin()'] LOOP
    EXECUTE format('REVOKE EXECUTE ON FUNCTION %s FROM PUBLIC', f);
    EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO cairn_app', f);
  END LOOP;
END $$;
