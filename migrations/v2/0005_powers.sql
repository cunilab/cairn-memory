-- Steps that may do more than a request: small functions with one job each. They run as the owner of the tables, so each
-- one checks by itself who asks. Whoever isn't named at the end can't call them.
SELECT set_config('search_path', quote_ident(current_schema()) || ', public, pg_temp', true);

-- May I read this memory? For functions that answer with something a request can't read itself
CREATE FUNCTION can_read(which text) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  RETURN EXISTS (SELECT 1 FROM items WHERE code = which AND (space_id IN (SELECT readable_spaces()) OR code IN (SELECT my_files())
                    OR (other_speaker IS NULL AND saved_by = me() AND space_id IN (SELECT my_chats()))));

-- 1. BLANK A SECRET. Its characters become [REDACTED] wherever they stand. The row, its dates and its history stay
CREATE FUNCTION blank_words(which text, secret text) RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE r CONSTANT text := '[REDACTED]'; old text; writer text;
  j text := to_jsonb(secret)::text;                                          -- as it stands inside JSON
BEGIN
  IF length(secret) < 4 THEN RETURN false; END IF;
  j := substr(j, 2, length(j) - 2);
  PERFORM set_config('cairn.blank', 'yes', true);
  UPDATE items SET answer = left(replace(answer, secret, r), 240), topic = left(replace(topic, secret, r), 40),
    more = left(replace(more, secret, r), CASE WHEN old_id IS NULL THEN 8000 ELSE 24000 END), said = left(replace(said, secret, r), 300),
    proof = ARRAY(SELECT replace(p, secret, r) FROM unnest(proof) p), answer_hash = 'blanked ' || code,
    instead_of = ARRAY(SELECT replace(p, secret, r) FROM unnest(instead_of) p)
    WHERE code = which RETURNING old_id, saved_by INTO old, writer;
  UPDATE item_asks   SET ask = left(replace(ask, secret, r), 120) WHERE code = which;
  UPDATE item_names  SET name = replace(name, secret, r) WHERE code = which AND position(secret IN name) > 0;
  UPDATE item_checks SET has = left(replace(has, secret, r), 200), path = replace(path, secret, r),
    was_at = ARRAY(SELECT replace(p, secret, r) FROM unnest(was_at) p) WHERE code = which;
  UPDATE item_source SET content = left(replace(content, secret, r), 2048) WHERE code = which;
  UPDATE item_alarms SET command = replace(command, secret, r) WHERE code = which AND position(secret IN command) > 0;
  UPDATE deliveries  SET command = replace(command, secret, r) WHERE code = which AND position(secret IN command) > 0;
  UPDATE item_files  SET name = left(replace(name, secret, r), 200), repo_path = replace(repo_path, secret, r) WHERE code = which;
  UPDATE item_from   SET place = left(replace(place, secret, r), 80), person = left(replace(person, secret, r), 80),
    said = left(replace(said, secret, r), 300) WHERE code = which;
  UPDATE item_vectors SET source_hash = '', embedding = array_fill(0::real, ARRAY[384])::vector WHERE code = which;  -- a job makes it again
  UPDATE item_origin SET record = replace(record::text, j, r)::jsonb, aliases = replace(aliases::text, j, r)::jsonb,
    names = replace(names::text, j, r)::jsonb WHERE code = which;
  UPDATE memories SET title = left(replace(title, secret, r), 200), summary = left(replace(summary, secret, r), 1000),
    reason = replace(reason, secret, r), detail = replace(detail, secret, r), fields = replace(fields::text, j, r)::jsonb,
    evidence = ARRAY(SELECT replace(e, secret, r) FROM unnest(evidence) e), applies_when = replace(applies_when::text, j, r)::jsonb,
    embedding = NULL, embedding_source = NULL WHERE memory_id = old;
  UPDATE memory_aliases SET text = replace(text, secret, r), embedding = NULL, embedding_source = NULL WHERE memory_id = old;
  UPDATE entities SET name = replace(name, secret, r) WHERE memory_id = old AND position(secret IN name) > 0;
  UPDATE works SET goal = left(replace(goal, secret, r), 240), next = left(replace(next, secret, r), 240),
    done = ARRAY(SELECT replace(x, secret, r) FROM unnest(done) x), open = ARRAY(SELECT replace(x, secret, r) FROM unnest(open) x),
    dead_end = ARRAY(SELECT replace(x, secret, r) FROM unnest(dead_end) x) WHERE code = which
    RETURNING person_id INTO writer;
  IF NOT FOUND THEN SELECT saved_by INTO writer FROM items WHERE code = which; END IF;
  UPDATE work_log SET was = replace(was::text, j, r)::jsonb WHERE code = which;
  UPDATE observations SET content = replace(content, secret, r), context = replace(context::text, j, r)::jsonb
    WHERE person_id = writer AND (position(secret IN content) > 0 OR position(j IN context::text) > 0);
  UPDATE lookup_log SET query = replace(query, secret, r) WHERE person_id = writer AND position(secret IN query) > 0;
  UPDATE hook_brief_stages SET context = replace(context::text, j, r)::jsonb WHERE person_id = writer AND position(j IN context::text) > 0;
  PERFORM set_config('cairn.blank', '', true);
  INSERT INTO item_log (code, from_state, to_state, reason, person_id, device_id)
    SELECT code, state, state, 'secret blanked', ctx('person'), ctx('device') FROM items WHERE code = which;
  RETURN true;
END $$;

-- The writer, the project's owner or the administrator, in the app. Never an agent
CREATE FUNCTION may_blank(which text) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  RETURN coalesce(ctx('app') = 'yes' AND (EXISTS (
     SELECT 1 FROM items i JOIN spaces s USING (space_id) LEFT JOIN projects p ON p.project_id = s.project_id
      WHERE i.code = which AND (i.saved_by = me()
         OR (i.space_id IN (SELECT readable_spaces()) AND (p.owner_id = me() OR (is_admin() AND s.kind <> 'me')))))
     OR EXISTS (SELECT 1 FROM works WHERE code = which AND person_id = me())), false);
CREATE FUNCTION blank_secret(which text, secret text) RETURNS boolean LANGUAGE sql SECURITY DEFINER
  RETURN CASE WHEN may_blank(which) THEN blank_words(which, secret) ELSE false END;

-- The same for what Cairn learned from commands: by the job that knows the shapes of secrets, or by the owner of the project
CREATE FUNCTION blank_learned(secret text, project text DEFAULT NULL, which text DEFAULT NULL) RETURNS integer
LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE r CONSTANT text := '[REDACTED]'; n integer; all_of integer := 0;
BEGIN
  IF length(secret) < 4 THEN RETURN 0; END IF;
  PERFORM set_config('cairn.blank', 'yes', true);
  UPDATE errors SET line = left(replace(line, secret, r), 200), command = left(replace(command, secret, r), 200)
   WHERE position(secret IN line || ' ' || command) > 0 AND (project IS NULL OR (project_id = project AND error = which));
  GET DIAGNOSTICS n = ROW_COUNT; all_of := all_of + n;
  UPDATE error_ends SET commands = ARRAY(SELECT replace(c, secret, r) FROM unnest(commands) c),
                        files = ARRAY(SELECT replace(f, secret, r) FROM unnest(files) f)
   WHERE position(secret IN array_to_string(commands || files, ' ')) > 0 AND (project IS NULL OR (project_id = project AND error = which));
  GET DIAGNOSTICS n = ROW_COUNT; all_of := all_of + n;
  UPDATE project_runs SET command = left(replace(command, secret, r), 200) WHERE position(secret IN command) > 0 AND project IS NULL;
  GET DIAGNOSTICS n = ROW_COUNT; all_of := all_of + n;
  PERFORM set_config('cairn.blank', '', true);
  RETURN all_of;
END $$;
CREATE FUNCTION blank_error(project text, which text, secret text) RETURNS boolean LANGUAGE sql SECURITY DEFINER
  RETURN CASE WHEN ctx('app') = 'yes' AND (is_admin() OR EXISTS (SELECT 1 FROM projects WHERE project_id = project AND owner_id = me()))
              THEN blank_learned(secret, project, which) > 0 ELSE false END;

-- 2. FILES
-- The bytes are here, and I could open them through some memory. So nobody has to send them again
CREATE FUNCTION can_open(content text) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  RETURN EXISTS (SELECT 1 FROM item_files f JOIN files b USING (hash)
                  WHERE f.hash = content AND b.on_disk AND f.proven_at IS NOT NULL AND f.blanked_at IS NULL AND can_read(f.code));
-- Hang a file on a memory. 'have': the bytes are here and the writer could read them. 'send': send them. Whoever only knows
-- a hash gets 'send', the same answer as for a file that nobody has
CREATE FUNCTION add_file(which text, nr int, content text, bytes bigint, media text, named text, path text, at_commit text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE have boolean;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM items WHERE code = which AND saved_by = asker() AND space_id IN (SELECT writable_spaces())) THEN
    RAISE EXCEPTION 'not_found'; END IF;
  have := can_open(content);
  INSERT INTO files (hash, size, kind) VALUES (content, bytes, media) ON CONFLICT DO NOTHING;
  INSERT INTO item_files (code, n, hash, name, repo_path, repo_commit, proven_at)
    VALUES (which, nr, content, named, path, at_commit, CASE WHEN have THEN now() END);
  RETURN CASE WHEN have THEN 'have' ELSE 'send' END;
END $$;
-- The next part of a file, or not? 'send': mine, and not here yet. Or it was here, I could open it, and the server has lost it.
-- 'have': nothing to do, also when it came with another memory meanwhile. Nothing at all for somebody else's
CREATE FUNCTION file_wants(which text, nr int) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE f item_files;
BEGIN
  SELECT * INTO f FROM item_files WHERE code = which AND n = nr AND blanked_at IS NULL;
  IF f.proven_at IS NOT NULL AND can_read(which) THEN
    RETURN CASE WHEN (SELECT on_disk FROM files WHERE hash = f.hash) THEN 'have' ELSE 'send' END; END IF;
  IF f.code IS NULL OR NOT EXISTS (SELECT 1 FROM items WHERE code = which AND saved_by = asker()) THEN RETURN NULL; END IF;
  IF f.proven_at IS NULL AND NOT can_open(f.hash) THEN RETURN 'send'; END IF;
  UPDATE item_files SET proven_at = coalesce(proven_at, now()) WHERE code = which AND n = nr;
  RETURN 'have';
END $$;
-- The computer from which a file still has to come
CREATE FUNCTION waits_on(which text) RETURNS text LANGUAGE sql STABLE SECURITY DEFINER
  RETURN (SELECT d.name FROM items i JOIN devices d USING (device_id) WHERE i.code = which AND can_read(which));
-- The server has all bytes and has counted the hash itself. Size and kind are what it measured, not what somebody said
CREATE FUNCTION file_arrived(which text, nr int, content text, bytes bigint, media text) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  UPDATE item_files f SET proven_at = coalesce(f.proven_at, now()) FROM items i
   WHERE f.code = which AND f.n = nr AND f.hash = content AND f.blanked_at IS NULL AND i.code = f.code
     AND (i.saved_by = asker() OR (f.proven_at IS NOT NULL AND can_read(which)));
  IF NOT FOUND THEN RETURN false; END IF;
  UPDATE files SET on_disk = true, size = bytes, kind = media WHERE hash = content;
  RETURN true;
END $$;
-- Blank a whole file, with every copy made from it and wherever the same person saved it. The memory, name, hash and dates stay.
-- 'gone': no other memory uses these bytes, so the server removes them. 'used': somebody else saved the same file
CREATE FUNCTION blank_file(which text, nr int) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE h text;
BEGIN
  SELECT hash INTO h FROM item_files WHERE code = which AND n = nr AND blanked_at IS NULL;
  IF NOT FOUND OR NOT may_blank(which) THEN RETURN NULL; END IF;
  WITH RECURSIVE all_of_it AS (
    SELECT f.code FROM item_files f JOIN items i USING (code)
     WHERE f.hash = h AND i.saved_by = (SELECT saved_by FROM items WHERE code = which)
    UNION SELECT c.code FROM all_of_it a JOIN item_from c ON c.copy_of = a.code),
  done AS (UPDATE item_files f SET blanked_at = now() FROM all_of_it a
            WHERE f.code = a.code AND f.hash = h AND f.blanked_at IS NULL RETURNING f.code)
  INSERT INTO item_log (code, from_state, to_state, reason, person_id)
    SELECT DISTINCT i.code, i.state, i.state, 'file blanked', me() FROM items i WHERE i.code IN (SELECT code FROM done);
  IF EXISTS (SELECT 1 FROM item_files WHERE hash = h AND blanked_at IS NULL AND proven_at IS NOT NULL) THEN RETURN 'used'; END IF;
  UPDATE files SET on_disk = false WHERE hash = h;
  RETURN 'gone';
END $$;
-- Files that I used here and that have a newer version by now
CREATE FUNCTION newer_files(project text) RETURNS TABLE (used text, newest text) LANGUAGE sql STABLE BEGIN ATOMIC
  WITH RECURSIVE mine AS (SELECT code, told_of FROM file_uses WHERE project_id = project),
  up AS (
    SELECT m.code AS used, i.replaced_by AS next FROM mine m JOIN items i USING (code) WHERE i.state = 'replaced'
    UNION SELECT up.used, i.replaced_by FROM up JOIN items i ON i.code = up.next WHERE i.state = 'replaced')
  SELECT up.used, i.code FROM up JOIN items i ON i.code = up.next JOIN mine m ON m.code = up.used
   WHERE i.state = 'current' AND m.told_of IS DISTINCT FROM i.code;
END;

-- 3. CODES, PLACES AND CHECKS
-- The first of these names that no memory and no work has, also of other people. It says nothing about the taken ones
CREATE FUNCTION free_code(wanted text[]) RETURNS text LANGUAGE sql VOLATILE SECURITY DEFINER
  RETURN (SELECT c FROM unnest(wanted) WITH ORDINALITY x (c, o)
           WHERE NOT EXISTS (SELECT 1 FROM items WHERE code = c) AND NOT EXISTS (SELECT 1 FROM works WHERE code = c)
           ORDER BY o LIMIT 1);
-- The space of a chat or mail thread, for the account whose agent works there. Another account that names it gets its own
CREATE FUNCTION place_of(hash text, named text) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE found text;
BEGIN
  SELECT space_id INTO found FROM spaces WHERE chat_account = asker() AND chat_hash = hash;
  IF found IS NULL AND asker() IS NOT NULL THEN
    INSERT INTO spaces (space_id, kind, chat_hash, chat_account, place_kind)
      VALUES ('chat_' || left(encode(sha256(convert_to(asker() || ' ' || hash, 'UTF8')), 'hex'), 24), 'chat', hash, asker(), named)
      ON CONFLICT DO NOTHING;
    SELECT space_id INTO found FROM spaces WHERE chat_account = asker() AND chat_hash = hash;
  END IF;
  RETURN found;
END $$;
-- Say what this chat or mail thread is about, or nothing with NULL: only I, alone, and only a project of mine
CREATE FUNCTION link_chat(project text) RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  UPDATE spaces SET linked_project = project WHERE space_id = ctx('chat') AND chat_account = me()
     AND (project IS NULL OR project IN (SELECT my_projects()));
  RETURN FOUND;
END $$;
-- The line of a check moved to another file: the check follows it. The old place stays in was_at, who and when in the log.
-- Only from the place the caller knows, so two computers that saw the same move change it once
CREATE FUNCTION move_check(which text, nr int, old_path text, new_path text, at_commit text) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE now_is text;
BEGIN
  SELECT i.state INTO now_is FROM items i JOIN spaces s USING (space_id)
   WHERE i.code = which AND i.state IN ('current','waiting','disputed') AND s.project_id IN (SELECT my_projects()) FOR UPDATE OF i;
  IF NOT FOUND THEN RETURN false; END IF;
  UPDATE item_checks SET path = new_path, held_commit = at_commit, last_result = 'holds', last_at = now(),
         was_at = array_remove(was_at, old_path) || old_path
   WHERE code = which AND n = nr AND path = old_path AND new_path <> old_path AND has IS NOT NULL;
  IF NOT FOUND THEN RETURN false; END IF;
  INSERT INTO item_log (code, from_state, to_state, reason, person_id, device_id)
    VALUES (which, now_is, now_is, 'code moved', me(), ctx('device'));
  RETURN true;
END $$;

-- Somebody looked at a memory of an older server and says that it is still right. Once is enough
CREATE FUNCTION still_right(which text) RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  INSERT INTO item_log (code, from_state, to_state, reason, person_id, device_id)
  SELECT i.code, i.state, i.state, 'right', coalesce(me(), asker()), ctx('device') FROM items i
   WHERE i.code = which AND i.old_id IS NOT NULL AND i.space_id IN (SELECT readable_spaces()) AND ctx('origin') IS DISTINCT FROM 'automation'
     AND NOT EXISTS (SELECT 1 FROM item_log l WHERE l.code = which AND l.reason = 'right');
  RETURN FOUND;
END $$;

-- Names that a general lesson may not hold: my projects and their teams, who works in them, and private subjects
CREATE FUNCTION private_names() RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  SELECT name FROM projects WHERE project_id IN (SELECT my_projects())
  UNION SELECT t.name FROM teams t JOIN projects p USING (team_id) WHERE p.project_id IN (SELECT my_projects())
  UNION SELECT split_part(email, '@', 1) FROM accounts JOIN project_members m USING (person_id) WHERE m.project_id IN (SELECT my_projects())
  UNION SELECT subject FROM subjects WHERE shelf IN ('project','person','organisation','thing')
     AND (subject IN (SELECT about FROM items WHERE space_id IN (SELECT readable_spaces()))
       OR subject IN (SELECT subject FROM project_stack WHERE project_id IN (SELECT my_projects())));
END;

-- 4. REASONS, EXCEPTIONS AND WARNINGS
-- Which changed reasons does a memory stand on, however far away? Nothing is written, so an undone change heals by itself.
-- A reason that I can't read counts too, and comes without its code
CREATE FUNCTION shaken(which text) RETURNS TABLE (reason text, now_is text) LANGUAGE sql STABLE SECURITY DEFINER BEGIN ATOMIC
  WITH RECURSIVE up AS (
    SELECT on_code, looked_at FROM item_rests WHERE code = which AND can_read(which)
    UNION SELECT r.on_code, r.looked_at FROM up JOIN item_rests r ON r.code = up.on_code)
  SELECT DISTINCT CASE WHEN can_read(i.code) THEN i.code END,
         CASE WHEN i.replaced_by IS NULL THEN i.state WHEN can_read(i.replaced_by) THEN i.replaced_by END
    FROM up JOIN items i ON i.code = up.on_code
   WHERE i.state = 'disputed' OR (i.state IN ('replaced','retired') AND coalesce(i.counts_to, 'infinity') > up.looked_at);
END;
-- A lesson stops interrupting for a command that ran anyway and worked in two sessions, and more than twice as often as it
-- failed. So a right warning stays for a command that only works now and then. Never a rule
CREATE FUNCTION is_quiet(which text, cmd text) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  RETURN (SELECT NOT i.rule AND count(*) FILTER (WHERE a.worked) >= 2 AND count(*) FILTER (WHERE a.worked) > 2 * count(*) FILTER (WHERE NOT a.worked)
            FROM items i LEFT JOIN item_alarms a ON a.code = i.code AND a.command = cmd WHERE i.code = which AND can_read(which) GROUP BY i.rule);

-- 5. THE LIBRARY
-- Same main version: 17.2 and 17.7 fit, 0.8.1 and 0.9.0 don't. Unknown on either side fits, and is marked
CREATE FUNCTION fits(a text, b text) RETURNS boolean LANGUAGE sql IMMUTABLE
  RETURN a IS NULL OR b IS NULL OR
    CASE WHEN split_part(a,'.',1) = '0' THEN split_part(a,'.',2) = split_part(b,'.',2) AND split_part(b,'.',1) = '0'
         ELSE split_part(a,'.',1) = split_part(b,'.',1) END;

-- Does Cairn help? After a failed command 1 of 5 lessons is held back. The answer is read at 150, 300, 600, 1,200 and
-- 2,400 cases and at no other time, because looking every day finds an effect that isn't there. The range is the difference
-- of the two rates, 2.6 standard errors to each side: over all five looks about 1 false answer in 20
CREATE FUNCTION does_it_help()
RETURNS TABLE (cases bigint, with_lesson numeric, without_lesson numeric, low numeric, high numeric, known boolean, hold_one_in integer)
LANGUAGE sql STABLE BEGIN ATOMIC
  WITH d AS (SELECT day, sum(shown) OVER w AS s, sum(shown_ok) OVER w AS sk, sum(held) OVER w AS h, sum(held_ok) OVER w AS hk
               FROM help_days WINDOW w AS (ORDER BY day)),
  look AS (SELECT DISTINCT ON (l.at) l.at, d.* FROM unnest(ARRAY[150,300,600,1200,2400]) l(at) JOIN d ON d.s + d.h >= l.at
            WHERE d.s > 0 AND d.h > 0 ORDER BY l.at, d.day),
  r AS (SELECT at, s, h, sk::numeric / s AS a, hk::numeric / h AS b,
               2.6 * sqrt((sk + 1.0) * (s - sk + 1) / (s + 2.0) ^ 2 / s + (hk + 1.0) * (h - hk + 1) / (h + 2.0) ^ 2 / h) AS e FROM look)
  SELECT s + h, round(a, 2), round(b, 2), round(a - b - e, 2), round(a - b + e, 2), abs(a - b) > e,
         CASE WHEN bool_or(abs(a - b) > e) OVER () THEN 20 ELSE 5 END
    FROM r ORDER BY at DESC LIMIT 1;
END;
-- How often the next try works without a lesson: the cases that were held back. It starts at half, with the weight of 30 cases
CREATE FUNCTION without_lesson() RETURNS numeric LANGUAGE sql STABLE
  RETURN (SELECT (coalesce(sum(held_ok), 0) + 15.0) / (coalesce(sum(held), 0) + 30) FROM help_days);
-- How often the advice of a lesson worked. A use at home proves nothing about other projects, a failure counts everywhere.
-- One is added to both sides, so two that worked are 3 of 4 and not 100%
CREATE FUNCTION lesson_rate(which text) RETURNS numeric LANGUAGE sql STABLE SECURITY DEFINER
  RETURN (SELECT (coalesce(sum(h.worked) FILTER (WHERE h.project_id IS DISTINCT FROM i.born_in), 0) + 1.0)
       / (coalesce(sum(h.worked) FILTER (WHERE h.project_id IS DISTINCT FROM i.born_in), 0) + coalesce(sum(h.failed), 0) + 2)
    FROM items i LEFT JOIN item_held h USING (code) WHERE i.code = which AND can_read(which) GROUP BY i.code);
CREATE FUNCTION fails_elsewhere(which text) RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
  RETURN EXISTS (SELECT 1 FROM item_held WHERE code = which AND failed > 0) AND lesson_rate(which) < without_lesson() + 0.10;

-- What a project uses now, as cairn read it from the lock files. A name that left them leaves the list. A subject that an
-- agent named first is a practice until a lock file shows that it is a public package. `own/` marks one that isn't public
CREATE FUNCTION now_uses(here text, names text[], versions text[], shelves text[]) RETURNS integer
LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE n integer;
BEGIN
  PERFORM 1 FROM projects WHERE project_id = here AND project_id IN (SELECT my_projects()) FOR NO KEY UPDATE;
  IF NOT FOUND OR ctx('origin') = 'automation' OR EXISTS (SELECT 1 FROM unnest(names, shelves) u (name, shelf)
       WHERE starts_with(name, 'own/') <> (shelf = 'thing') OR shelf IN ('practice','project','person','organisation')) THEN RETURN NULL; END IF;
  INSERT INTO subjects AS s (subject, shelf) SELECT name, shelf FROM unnest(names, shelves) u (name, shelf) ORDER BY name
    ON CONFLICT (subject) DO UPDATE SET shelf = excluded.shelf WHERE s.shelf = 'practice';
  DELETE FROM project_stack WHERE project_id = here AND subject <> ALL (names);
  INSERT INTO project_stack (project_id, subject, version) SELECT here, name, version FROM unnest(names, versions) u (name, version)
    ON CONFLICT (project_id, subject) DO UPDATE SET version = excluded.version, seen_at = now();
  GET DIAGNOSTICS n = ROW_COUNT;
  RETURN n;
END $$;

-- What may come into this project from elsewhere: the library, and other projects of the same person. Runs with the
-- reader's own rights, so every rule for reading still counts
CREATE FUNCTION from_elsewhere(here text)
RETURNS TABLE (code text, held bigint, in_library boolean, version text) LANGUAGE sql STABLE BEGIN ATOMIC
  SELECT i.code, (SELECT count(*) FROM item_held h WHERE h.code = i.code AND h.worked > 0) AS held, s.kind = 'library', i.about_version
    FROM items i JOIN spaces s USING (space_id)
    JOIN project_stack k ON k.subject = i.about AND k.project_id = here
    JOIN subjects j ON j.subject = i.about AND j.public
   WHERE i.state = 'current' AND i.general AND fits(i.about_version, k.version)
     AND (CASE WHEN s.kind = 'library' THEN NOT fails_elsewhere(i.code)
               ELSE s.project_id <> here AND NOT EXISTS (SELECT 1 FROM projects p WHERE p.project_id = s.project_id AND p.closed) END)
   ORDER BY held DESC, i.counts_from DESC;
END;
-- cairn reports a use only when it can see one: a command failed, this memory was shown, and the next try holds a command
-- or option that it names. The agent's own word doesn't count, because agents overrate themselves.
-- In: it worked in two projects besides its own, and at least 15 points more often than without a lesson. Then everybody
-- gets it, same code, same words. Out: less than 10 points more often. Then it goes home, and can come back by new proof
CREATE FUNCTION used(which text, here text, ok boolean) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE i items; places int; inside boolean; goes text; why text;
BEGIN
  SELECT * INTO i FROM items WHERE code = which AND space_id IN (SELECT readable_spaces()) FOR UPDATE;
  IF NOT FOUND OR here NOT IN (SELECT my_projects()) THEN RETURN 'not_found'; END IF;
  INSERT INTO item_held (code, project_id, worked, failed, person_id, version)
    SELECT which, here, ok::int, (NOT ok)::int, me(), (SELECT version FROM project_stack WHERE project_id = here AND subject = i.about)
    ON CONFLICT (code, project_id) DO UPDATE SET worked = item_held.worked + excluded.worked,
       failed = item_held.failed + excluded.failed, version = excluded.version, at = now();
  SELECT count(*) INTO places FROM item_held WHERE code = which AND worked > 0 AND project_id IS DISTINCT FROM i.born_in;
  inside := EXISTS (SELECT 1 FROM spaces WHERE space_id = i.space_id AND kind = 'library');
  IF NOT inside AND i.general AND i.state = 'current' AND places >= 2 AND lesson_rate(which) >= without_lesson() + 0.15
     AND NOT EXISTS (SELECT 1 FROM projects WHERE project_id = i.born_in AND closed)
     AND EXISTS (SELECT 1 FROM subjects WHERE subject = i.about AND public) THEN
    SELECT space_id INTO goes FROM spaces WHERE kind = 'library'; why := 'into the library';
  ELSIF inside AND fails_elsewhere(which) THEN
    SELECT space_id INTO goes FROM spaces WHERE project_id = i.born_in; why := 'out of the library';
    IF goes IS NULL THEN RETURN 'silent'; END IF;             -- a global one of 0.1 has no home: a search still finds it
  END IF;
  IF goes IS NULL THEN RETURN 'noted'; END IF;
  UPDATE items SET space_id = goes WHERE code = which;
  INSERT INTO item_log (code, from_state, to_state, reason) VALUES (which, i.state, i.state, why);
  RETURN why;
END $$;

-- 6. WHAT A SESSION SHOWED
-- On a save, Cairn takes the last failed command of the session and the first one after it that worked. The agent writes
-- nothing for this, and the proof doesn't expire with the raw messages after 30 days
CREATE FUNCTION attach_source(which text) RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE i items; f observations; n integer;
BEGIN
  SELECT * INTO i FROM items WHERE code = which AND saved_by = me() AND session_id = ctx('session') AND NOT general;
  IF NOT FOUND THEN RETURN 0; END IF;
  SELECT * INTO f FROM observations o WHERE o.person_id = i.saved_by AND o.session_id = i.session_id
     AND o.kind = 'command' AND NOT o.ok AND o.captured_at <= i.created_at ORDER BY o.captured_at DESC LIMIT 1;
  IF NOT FOUND THEN RETURN 0; END IF;
  INSERT INTO item_source (code, kind, content, at) VALUES (which, 'failed', left(f.content, 1024), f.captured_at) ON CONFLICT DO NOTHING;
  INSERT INTO item_source (code, kind, content, at) SELECT which, 'worked', left(o.content, 1024), o.captured_at FROM observations o
    WHERE o.person_id = i.saved_by AND o.session_id = i.session_id AND o.kind = 'command' AND o.ok
      AND o.captured_at > f.captured_at AND o.captured_at <= i.created_at ORDER BY o.captured_at LIMIT 1 ON CONFLICT DO NOTHING;
  SELECT count(*) INTO n FROM item_source WHERE code = which;
  RETURN n;
END $$;

-- What ended this error in earlier sessions? A long list of changes explains nothing, so it only counts as a session
CREATE FUNCTION seen_before(project text, which text, session text)
RETURNS TABLE (what text, kind text, times bigint, sessions bigint, last_at timestamptz) LANGUAGE sql STABLE BEGIN ATOMIC
  WITH e AS (SELECT * FROM error_ends WHERE project_id = project AND error = which AND session_id <> session),
  n AS (SELECT count(*) AS sessions, max(at) AS last_at FROM e),
  x AS (SELECT '' AS what, 'again' AS kind, at FROM e WHERE how = 'again'
        UNION ALL SELECT unnest(commands), 'command', at FROM e WHERE cardinality(commands) <= 2 AND cardinality(files) <= 3
        UNION ALL SELECT unnest(files), 'file', at FROM e WHERE cardinality(commands) <= 2 AND cardinality(files) <= 3)
  SELECT x.what, x.kind, count(*), n.sessions, n.last_at FROM x, n GROUP BY 1, 2, 4, 5
   ORDER BY 3 DESC, kind = 'file', max(x.at) DESC LIMIT 3;
END;
-- One command for each job: it worked in two sessions, and in a third as many as the most used one, it is still in use, no
-- memory warns of it, and it prints the least. So a narrow test that prints little doesn't take the place of all tests
CREATE FUNCTION runs_here(project text) RETURNS TABLE (job text, command text) LANGUAGE sql STABLE BEGIN ATOMIC
  SELECT DISTINCT ON (r.job) r.job, r.command
    FROM (SELECT *, max(p.last_at) OVER w AS newest, max(p.sessions) OVER w AS most FROM project_runs p WHERE p.project_id = project AND p.sessions >= 2
            WINDOW w AS (PARTITION BY p.job)) r
   WHERE 3 * r.sessions >= r.most AND r.last_at > r.newest - interval '14 days'
     AND NOT EXISTS (SELECT 1 FROM items i, unnest(i.instead_of) bad
                      WHERE i.state = 'current' AND (r.command = bad OR starts_with(r.command, bad || ' ')))
   ORDER BY r.job, r.bytes, r.last_at DESC;
END;

-- Where does this session work? Whoever works in a project is in it, so the first request from its folder lets them in: with an
-- account, and not after an owner took them out. An empty double leads to the project with the memories, and one that rested is
-- back on the lists
CREATE FUNCTION at_work(project text) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE p projects;
BEGIN
  SELECT f.* INTO p FROM projects e JOIN projects f ON f.project_id = coalesce(e.same_as, e.project_id) WHERE e.project_id = project;
  IF p.project_id IS NULL OR me() IS NULL THEN RETURN project; END IF;
  IF p.project_id NOT IN (SELECT my_projects()) THEN
    INSERT INTO project_members (project_id, person_id) SELECT p.project_id, me() WHERE p.archived_at IS NULL ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN project; END IF;                                -- `stay_out` keeps out who was taken out
    INSERT INTO audit_events (audit_id, person_id, device_id, action, subject_id, metadata)
      VALUES ('aud_' || replace(gen_random_uuid()::text, '-', ''), me(), ctx('device'), 'project_auto_joined', p.project_id,
              jsonb_build_object('project_id', p.project_id, 'person', me(), 'device', ctx('device'), 'source', 'project_file'));
  END IF;
  IF p.rests_since IS NOT NULL THEN UPDATE projects SET rests_since = NULL WHERE project_id = p.project_id; END IF;
  RETURN p.project_id;
END $$;

-- 7. WHO MAY CALL WHAT. PostgreSQL lets everybody call a new function, so first nobody may
DO $$ DECLARE f regprocedure; BEGIN
  FOR f IN SELECT p.oid FROM pg_proc p WHERE p.pronamespace = current_schema()::regnamespace AND p.prorettype <> 'trigger'::regtype
            AND p.proname IN ('can_read','free_code','private_names','blank_words','may_blank','blank_secret','blank_learned','blank_error','can_open','add_file','file_wants','waits_on','file_arrived','blank_file',
              'newer_files','place_of','link_chat','move_check','still_right','shaken','is_quiet','fits','does_it_help','without_lesson','lesson_rate','fails_elsewhere',
              'now_uses','from_elsewhere','used','attach_source','seen_before','runs_here','at_work') LOOP
    EXECUTE format('REVOKE EXECUTE ON FUNCTION %s FROM PUBLIC', f);
    EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO %I', f, CASE WHEN f::text ~ 'blank_(words|learned)' THEN 'cairn_jobs' ELSE 'cairn_app' END);
  END LOOP;
END $$;
