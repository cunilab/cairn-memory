-- Made-up people and memories for `v2_access.rs`. Each table that a login may read has a row here.

-- Gus was removed from shop, but older code let him in again. Old's account is closed. Eve has only an account.
INSERT INTO accounts (person_id, email, password_hash, is_admin, status, closed_at)
SELECT p, p || '@example.test', 'x', p = 'admin', CASE p WHEN 'old' THEN 'disabled' ELSE 'active' END, CASE p WHEN 'old' THEN now() END
  FROM unnest('{admin,ann,bob,cem,dee,eve,fay,gus,old}'::text[]) p;
INSERT INTO teams (team_id, name, created_by) VALUES ('tools', 'Tools', 'ann'), ('farmers', 'Farmers', 'dee');
INSERT INTO projects (project_id, owner_id, repository, name, team_id) VALUES
  ('shop', 'ann', 'example/shop', 'Shop', 'tools'), ('till', 'ann', 'example/till', 'Till', 'tools'), ('farm', 'dee', 'example/farm', 'Farm', 'farmers');
INSERT INTO project_members (project_id, person_id) VALUES
  ('shop', 'ann'), ('shop', 'bob'), ('shop', 'cem'), ('shop', 'gus'), ('shop', 'old'), ('till', 'ann'), ('till', 'dee'), ('farm', 'dee'),
  ('farm', 'bob'), ('farm', 'fay');
INSERT INTO project_removed (project_id, person_id, removed_by) VALUES ('shop', 'gus', 'ann');

-- Ann's agent works in a group, in a private chat and in a mailbox. The group is about shop.
INSERT INTO spaces (space_id, kind, person_id) SELECT 'me_' || person_id, 'me', person_id FROM accounts;
INSERT INTO spaces (space_id, kind, project_id) SELECT 'in_' || project_id, 'project', project_id FROM projects;
INSERT INTO spaces (space_id, kind, team_id) SELECT 'team_' || team_id, 'team', team_id FROM teams;
INSERT INTO spaces (space_id, kind) VALUES ('library', 'library');
INSERT INTO spaces (space_id, kind, chat_hash, chat_account, place_kind, linked_project) VALUES
  ('group', 'chat', 'h1', 'ann', 'chat', 'shop'), ('dm', 'chat', 'h2', 'ann', 'chat', NULL),
  ('mail', 'chat', 'h3', 'ann', 'mail', NULL), ('old_dm', 'chat', 'h4', 'old', 'chat', NULL);

-- `dr-ivan` is a person and `@acme/pay` a private package.
INSERT INTO subjects (subject, shelf) VALUES ('sqlx', 'package'), ('testing', 'practice'), ('dr-ivan', 'person'), ('@acme/pay', 'thing');
INSERT INTO project_stack (project_id, subject, version) VALUES ('shop', '@acme/pay', '1.0'), ('farm', 'sqlx', '0.8.2');

-- One memory in each place, named after it. `goth`, `doth` and `moth` are bare words of somebody else, `mfil` came with a file.
-- The one of the team and `libr` were born in shop, `libf` in farm.
INSERT INTO items (code, space_id, answer, state, saved_by, answer_hash, born_in, about, other_speaker, heard_from)
SELECT code, space_id, 'Secret ' || code, 'current', by, code, born, about, CASE WHEN outside THEN 'h9' END, CASE WHEN outside THEN 'outside' ELSE 'work' END
  FROM (VALUES ('mann', 'me_ann', 'ann', NULL, NULL, false), ('mbob', 'me_bob', 'bob', NULL, 'dr-ivan', false),
               ('mcem', 'me_cem', 'cem', NULL, 'testing', false), ('mdee', 'me_dee', 'dee', NULL, NULL, false),
               ('mgus', 'me_gus', 'gus', NULL, NULL, false), ('mold', 'me_old', 'old', NULL, NULL, false),
               ('shop', 'in_shop', 'old', 'shop', '@acme/pay', false), ('till', 'in_till', 'dee', 'till', NULL, false),
               ('farm', 'in_farm', 'dee', 'farm', 'sqlx', false), ('team', 'team_tools', 'ann', 'shop', NULL, false),
               ('libr', 'library', 'gus', 'shop', 'sqlx', false), ('libf', 'library', 'dee', 'farm', NULL, false),
               ('gann', 'group', 'ann', NULL, NULL, false), ('goth', 'group', 'ann', NULL, NULL, true),
               ('dann', 'dm', 'ann', NULL, NULL, false), ('doth', 'dm', 'ann', NULL, NULL, true),
               ('mfil', 'mail', 'ann', NULL, NULL, true), ('moth', 'mail', 'ann', NULL, NULL, true),
               ('oldd', 'old_dm', 'old', NULL, NULL, false), ('copy', 'in_shop', 'ann', 'shop', NULL, true),
               ('from', 'in_farm', 'dee', 'farm', NULL, false)) v (code, space_id, by, born, about, outside);

-- What hangs on a memory: the same on each.
INSERT INTO item_checks (code, n, path) SELECT code, 1, 'src/' || code || '.rs' FROM items;
INSERT INTO item_names (code, kind, name) SELECT code, k, k || ' of ' || code FROM items, unnest('{file,command}'::text[]) k;
INSERT INTO item_vectors (code, model, source_hash, embedding) SELECT code, 'm', 'h', array_fill(0.1::real, ARRAY[384])::vector FROM items;
INSERT INTO item_asks (code, kind, ask) SELECT code, 'saved', 'how about ' || code FROM items;
INSERT INTO item_source (code, kind, content, at) SELECT code, 'failed', 'output of ' || code, now() FROM items;
INSERT INTO item_origin (code, old_id, record, links, aliases, names, votes, usage)
  SELECT code, 'mem_' || code, '{}', '[]', '[]', '[]', '[]', '{}' FROM items;
INSERT INTO item_log (code, to_state, person_id) SELECT code, 'current', saved_by FROM items;
INSERT INTO item_held (code, project_id, worked, person_id) SELECT code, 'shop', 1, 'ann' FROM items;
INSERT INTO item_alarms (code, command, session_id, worked) SELECT code, 'psql -h db.' || code, 's', true FROM items;
INSERT INTO item_rests (code, on_code) VALUES ('team', 'shop'), ('shop', 'mbob'), ('mbob', 'team');
INSERT INTO pairs (pair_id, older, newer, signs) VALUES ('bob_shop', 'mbob', 'shop', '{same command}'), ('shop_team', 'shop', 'team', '{same command}'),
  ('group_ann', 'gann', 'mann', '{same command}'), ('shop_group', 'shop', 'gann', '{same command}');

-- Files: Bob only knows the hash of Ann's `plan.pdf` and never sent the bytes. The second file of `mann` was blanked. `copy` is
-- the invoice from the mailbox, now in shop. `from` came from shop and is in farm.
INSERT INTO files (hash, size, kind, on_disk) SELECT repeat(h, 64), 9, 'text/plain', true FROM unnest('{a,c,d,e}'::text[]) h;
INSERT INTO item_files (code, n, hash, name, proven_at, blanked_at) VALUES
  ('mann', 1, repeat('a', 64), 'plan.pdf', now(), NULL), ('mann', 2, repeat('c', 64), 'key.pdf', now(), now()),
  ('mbob', 1, repeat('a', 64), 'photo.png', NULL, NULL), ('mfil', 1, repeat('d', 64), 'invoice.pdf', now(), NULL),
  ('copy', 1, repeat('d', 64), 'invoice.pdf', now(), NULL), ('shop', 1, repeat('e', 64), 'logo.png', now(), NULL);
INSERT INTO item_from (code, kind, project_id, place, person, copy_of) VALUES ('mfil', 'mail', NULL, 'Invoice December', 'Budi', NULL),
  ('copy', 'mail', NULL, 'Invoice December', 'Budi', 'mfil'), ('from', 'project', 'shop', NULL, NULL, 'shop');
INSERT INTO file_uses (code, project_id, person_id) VALUES ('copy', 'shop', 'ann'), ('copy', 'shop', 'bob'), ('shop', 'shop', 'gus');

-- Work of Bob: `priv` is his own, `both` was his own before he shared it, `barn` is shared in farm.
INSERT INTO works (code, person_id, project_id, checkout, goal, shared) VALUES ('priv', 'bob', 'shop', 'main', 'Private goal', false),
  ('both', 'bob', 'shop', 'main', 'Written before sharing', false), ('barn', 'bob', 'farm', 'main', 'Paint it', true), ('wold', 'old', 'shop', 'main', 'x', false);
UPDATE works SET goal = 'Ship uploads', shared = true WHERE code = 'both';
UPDATE works SET next = 'open the pull request' WHERE code = 'both';

-- Two sessions for each of three people, and what was recorded in them.
INSERT INTO devices (device_id, person_id, name, token_hash) SELECT 'dev_' || p, p, 'laptop', 'hash of ' || p FROM unnest('{ann,bob,old}'::text[]) p;
INSERT INTO sessions (person_id, session_id) SELECT p, s || p FROM unnest('{ann,bob,old}'::text[]) p, unnest('{s_,z_}'::text[]) s;
INSERT INTO observations (person_id, event_id, session_id, role, source, content, content_hash, expires_at)
  SELECT person_id, 'e_' || session_id, session_id, 'user', 'hook', 'said in ' || session_id, session_id, now() + interval '9 days' FROM sessions;
INSERT INTO deliveries (receipt, person_id, session_id, code, moment, shown) SELECT 'r_' || session_id, person_id, session_id, 'shop', 'search', true FROM sessions;
INSERT INTO lookup_log (person_id, session_id, kind, query) SELECT person_id, session_id, 'search', 'looked up in ' || session_id FROM sessions;
INSERT INTO hook_brief_stages (person_id, device_id, session_id, callback_chain, scope_key, observation_id, context, recent_files, expires_at)
  SELECT person_id, 'dev_' || person_id, session_id, 'c', 'k', 'o_' || session_id, '{}', '{}', now() + interval '1 day' FROM sessions;
INSERT INTO person_days (person_id, day, shown) SELECT p, date '2026-01-01', 1 FROM unnest('{ann,bob,old}'::text[]) p;

-- Numbers, faults, and what was learned from commands.
INSERT INTO help_days (day, shown) VALUES (date '2026-01-01', 3);
INSERT INTO repairs (repair_id, fault, place, did) VALUES ('r1', 'vectors_missing', 'jobs', 'made again');
INSERT INTO errors (project_id, error, command, line) SELECT p, repeat('a', 16), 'cargo test', 'boom in ' || p FROM unnest('{shop,farm}'::text[]) p;
INSERT INTO error_ends (project_id, error, session_id, person_id, how) VALUES ('shop', repeat('a', 16), 's_bob', 'bob', 'again'), ('farm', repeat('a', 16), 's', 'dee', 'again');
INSERT INTO project_runs (project_id, job, command, last_session, bytes) SELECT p, 'test', 'make ' || p, 's', 9 FROM unnest('{shop,farm}'::text[]) p;
