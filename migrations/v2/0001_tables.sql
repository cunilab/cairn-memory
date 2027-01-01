-- The tables of 0.2.0. Runs after all files in `migrations/`, only with CAIRN_V2=1, and only adds.
-- What each table is for: apps/docs/content/v0.2.0/technical/data-model.mdx

CREATE TABLE teams (
  team_id    text PRIMARY KEY,
  name       text NOT NULL CHECK (char_length(btrim(name)) BETWEEN 1 AND 60),
  created_by text NOT NULL REFERENCES accounts,
  created_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE projects ADD COLUMN team_id   text REFERENCES teams;
ALTER TABLE projects ADD COLUMN closed    boolean NOT NULL DEFAULT false;  -- client work: nothing leaves it
ALTER TABLE projects ADD COLUMN same_as   text REFERENCES projects,         -- an empty double: the server uses the other one
  ADD CONSTRAINT not_its_own_double CHECK (same_as <> project_id);
ALTER TABLE projects ADD COLUMN rests_since timestamptz;                    -- empty and quiet: off the lists until the next session
ALTER TABLE skills ADD COLUMN project_id text REFERENCES projects,           -- empty: for every project
  ADD COLUMN used integer NOT NULL DEFAULT 0, ADD COLUMN used_at timestamptz;
ALTER TABLE accounts ADD COLUMN closed_at timestamptz;
ALTER TABLE sessions ADD COLUMN beginning text,                             -- first 60 characters of its first message
  ADD COLUMN worker boolean NOT NULL DEFAULT false;                          -- another agent wrote that message
CREATE INDEX sessions_beginning ON sessions (person_id, beginning, started_at) WHERE beginning IS NOT NULL;

CREATE TABLE project_removed (             -- the project file doesn't let these people back in
  project_id text NOT NULL REFERENCES projects,
  person_id  text NOT NULL REFERENCES accounts,
  removed_by text NOT NULL REFERENCES accounts,
  at         timestamptz NOT NULL DEFAULT now(),
  back_at    timestamptz,                  -- somebody let them in again
  PRIMARY KEY (project_id, person_id)
);

-- WHO CAN READ IT
CREATE TABLE spaces (
  space_id        text PRIMARY KEY,
  kind            text NOT NULL CHECK (kind IN ('me','project','team','chat','library')),
  person_id       text UNIQUE REFERENCES accounts,
  project_id      text UNIQUE REFERENCES projects,
  team_id         text UNIQUE REFERENCES teams,
  chat_hash       text,                        -- a chat, a mail thread or another place outside a project
  chat_account    text REFERENCES accounts,    -- the account whose agent works there
  place_kind      text CHECK (place_kind IN ('chat','mail','other')),
  linked_project  text REFERENCES projects,    -- what this place is about
  created_at      timestamptz NOT NULL DEFAULT now(),
  UNIQUE (chat_account, chat_hash),
  CHECK ((kind = 'me')      = (person_id  IS NOT NULL)),
  CHECK ((kind = 'project') = (project_id IS NOT NULL)),
  CHECK ((kind = 'team')    = (team_id    IS NOT NULL)),
  CHECK ((kind = 'chat')    = (chat_hash  IS NOT NULL AND chat_account IS NOT NULL)),
  CHECK ((kind = 'chat')    = (place_kind IS NOT NULL)),
  CHECK (kind = 'chat' OR linked_project IS NULL)
);
CREATE UNIQUE INDEX spaces_one_library ON spaces ((true)) WHERE kind = 'library';
-- Every account, project and team gets its space with it, and a server has one library. A chat gets its own when an agent
-- comes from there. The path is remembered by the function, with temporary tables last
SELECT set_config('search_path', quote_ident(current_schema()) || ', public, pg_temp', true);
CREATE FUNCTION add_space() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  CASE TG_TABLE_NAME
    WHEN 'accounts' THEN INSERT INTO spaces (space_id, kind, person_id)  VALUES ('me_' || NEW.person_id, 'me', NEW.person_id);
    WHEN 'projects' THEN INSERT INTO spaces (space_id, kind, project_id) VALUES ('in_' || NEW.project_id, 'project', NEW.project_id);
    ELSE                 INSERT INTO spaces (space_id, kind, team_id)    VALUES ('team_' || NEW.team_id, 'team', NEW.team_id);
  END CASE;
  RETURN NULL;
END $$;
CREATE TRIGGER add_space AFTER INSERT ON accounts FOR EACH ROW EXECUTE FUNCTION add_space();
CREATE TRIGGER add_space AFTER INSERT ON projects FOR EACH ROW EXECUTE FUNCTION add_space();
CREATE TRIGGER add_space AFTER INSERT ON teams    FOR EACH ROW EXECUTE FUNCTION add_space();
INSERT INTO spaces (space_id, kind) VALUES ('library', 'library');
INSERT INTO spaces (space_id, kind, person_id)  SELECT 'me_' || person_id, 'me', person_id FROM accounts;
INSERT INTO spaces (space_id, kind, project_id) SELECT 'in_' || project_id, 'project', project_id FROM projects;

-- WHAT A MEMORY IS ABOUT
CREATE TABLE subjects (                        -- the shelf follows from the subject, so no agent picks a category
  subject text PRIMARY KEY CHECK (subject ~ '^[a-z0-9@][a-z0-9@+._/-]{0,79}$'),
  shelf   text NOT NULL CHECK (shelf IN ('language','package','tool','service','platform','practice',
                                         'project','person','organisation','thing')),
  public  boolean GENERATED ALWAYS AS       -- a practice hides decisions, the last four are private: none leaves its space
            (shelf IN ('language','package','tool','service','platform')) STORED
);
CREATE TABLE project_stack (                   -- what a project uses, read by cairn from its lock files
  project_id text NOT NULL REFERENCES projects,
  subject    text NOT NULL REFERENCES subjects,
  version    text,
  seen_at    timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, subject)
);

-- WHAT IS KNOWN
CREATE TABLE items (
  code         text PRIMARY KEY CHECK (code ~ '^[a-z2-7]{4,5}$'),
  old_id       text UNIQUE REFERENCES memories, -- the 0.1 memory it was copied from
  space_id     text NOT NULL REFERENCES spaces,
  only_project text REFERENCES projects,        -- mine, but shown only in this project
  rule         boolean NOT NULL DEFAULT false,
  stop         boolean NOT NULL DEFAULT false,
  answer       text NOT NULL,
  topic        text NOT NULL DEFAULT '' CHECK (char_length(topic) <= 40),
  more         text NOT NULL DEFAULT '',
  instead_of   text[] NOT NULL DEFAULT '{}' CHECK (cardinality(instead_of) <= 3),
  proof        text[] NOT NULL DEFAULT '{}' CHECK (cardinality(proof) <= 5),
  said         text CHECK (char_length(said) <= 300),
  said_by      text REFERENCES accounts,
  rule_from    text REFERENCES items,           -- a rule that an agent carried on, because the file changed
  for_role     text CHECK (for_role ~ '^[a-z0-9][a-z0-9-]{0,39}$'),  -- 'main', 'worker', an agent or a role. Empty: everybody
  heard_from   text NOT NULL DEFAULT 'work' CHECK (heard_from IN ('person','work','outside')),
  other_speaker text,                           -- hash of who spoke, when it wasn't the owner of the account
  about        text REFERENCES subjects,
  about_version text,                           -- the version it was true for
  general      boolean NOT NULL DEFAULT false,  -- also true in a project that never heard of this one
  born_in      text REFERENCES projects,        -- shown only to members of that project
  state        text NOT NULL CHECK (state IN ('current','waiting','disputed','replaced','retired')),
  state_reason text CHECK (state_reason IN
                 ('unsure','automated','needs_person','check','wrong','forgotten','until','moved')),  -- moved: history of 0.1
  replaced_by   text REFERENCES items,
  replaces_code text REFERENCES items,          -- both only for an answer on a side branch
  on_branch     text,
  until         date,
  counts_from   timestamptz NOT NULL DEFAULT now(),
  counts_to     timestamptz,
  saved_by      text NOT NULL REFERENCES accounts,
  device_id     text,
  agent         text,
  session_id    text,
  answer_hash   text NOT NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  words tsvector GENERATED ALWAYS AS (
    setweight(to_tsvector('english',    answer || ' ' || topic), 'A') ||
    setweight(to_tsvector('indonesian', answer || ' ' || topic), 'A') ||
    setweight(to_tsvector('simple',     answer || ' ' || topic), 'A') ||
    setweight(to_tsvector('simple',     left(more, 4000)),       'C')) STORED,
  CHECK (char_length(answer) BETWEEN 1 AND 240),
  CHECK (char_length(more) <= CASE WHEN old_id IS NULL THEN 8000 ELSE 24000 END),
  CONSTRAINT rule_needs_a_person   CHECK (NOT rule OR said_by IS NOT NULL OR rule_from IS NOT NULL),
  CONSTRAINT only_rules_have_a_role CHECK (for_role IS NULL OR rule),
  CONSTRAINT general_is_a_lesson   CHECK (NOT general OR (NOT rule AND about IS NOT NULL)),
  CONSTRAINT general_is_bare       CHECK (NOT general OR (more = '' AND proof = '{}' AND said IS NULL)),  -- its proof is in item_source
  CONSTRAINT outside_has_no_power  CHECK (heard_from <> 'outside' OR NOT (rule OR stop OR general)),
  CONSTRAINT others_are_outside    CHECK (other_speaker IS NULL OR heard_from = 'outside'),
  CHECK (NOT stop OR (rule AND cardinality(instead_of) > 0)),
  CHECK (state <> 'replaced' OR replaced_by IS NOT NULL OR old_id IS NOT NULL),
  CHECK ((replaces_code IS NULL) = (on_branch IS NULL))
);
CREATE UNIQUE INDEX items_same_words ON items (space_id, coalesce(only_project, ''), answer_hash)
  WHERE state IN ('current','waiting') AND old_id IS NULL;   -- two people may have saved the same words in 0.1
CREATE INDEX items_space  ON items (space_id, state, counts_from DESC);
CREATE INDEX items_words      ON items USING gin (words) WHERE state IN ('current','waiting','disputed');
CREATE INDEX items_words_then ON items USING gin (words) WHERE state IN ('replaced','retired');  -- history, for as_of
CREATE INDEX items_about      ON items (about) WHERE general AND state = 'current';
CREATE INDEX items_newer  ON items (replaced_by) WHERE replaced_by IS NOT NULL;

CREATE TABLE item_checks (
  code        text NOT NULL REFERENCES items,
  n           smallint NOT NULL CHECK (n BETWEEN 1 AND 3),
  path        text NOT NULL CHECK (path !~ '(^/|^[A-Za-z]:|(^|/)\.\.(/|$))'),
  has         text CHECK (char_length(has) BETWEEN 1 AND 200),  -- empty: the file must exist
  held_commit text,
  was_at      text[] NOT NULL DEFAULT '{}',                       -- files it stood in before, oldest first
  last_result text CHECK (last_result IN ('holds','broken','unknown')),
  last_branch text,
  last_at     timestamptz,
  PRIMARY KEY (code, n)
);
CREATE INDEX item_checks_path ON item_checks (path);

-- FILES. The bytes lie in a folder of the server, named by their hash. A file always hangs on a memory
CREATE TABLE files (                           -- one row for each content, however many memories use it
  hash    text PRIMARY KEY CHECK (hash ~ '^[0-9a-f]{64}$'),   -- SHA-256
  size    bigint NOT NULL CHECK (size >= 0),
  kind    text NOT NULL CHECK (char_length(kind) <= 100),     -- read from the content, not from the name
  on_disk boolean NOT NULL DEFAULT false,
  at      timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE item_files (
  code        text NOT NULL REFERENCES items,
  n           smallint NOT NULL CHECK (n BETWEEN 1 AND 20),
  hash        text NOT NULL REFERENCES files,
  name        text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 200 AND name !~ '[/\\[:cntrl:]]'),
  repo_path   text CHECK (repo_path !~ '(^/|^[A-Za-z]:|(^|/)\.\.(/|$))'),   -- when it also lies in the repository
  repo_commit text,
  proven_at   timestamptz,                      -- the writer sent these bytes, or could read them. Empty: nobody gets them
  blanked_at  timestamptz,
  PRIMARY KEY (code, n)
);
CREATE INDEX item_files_hash ON item_files (hash);
CREATE TABLE item_from (                       -- where a memory from another place came from, as the harness says it
  code       text PRIMARY KEY REFERENCES items,
  kind       text NOT NULL CHECK (kind IN ('project','chat','mail','web','other')),
  project_id text REFERENCES projects,
  place      text CHECK (char_length(place)  BETWEEN 1 AND 80),   -- the name of the chat, the subject of the mail
  person     text CHECK (char_length(person) BETWEEN 1 AND 80),   -- who sent or said it
  sent_at    timestamptz,
  copy_of    text REFERENCES items,
  said       text CHECK (char_length(said) <= 300),               -- the words that shared something private
  CHECK ((kind = 'project') = (project_id IS NOT NULL))
);
CREATE INDEX item_from_copy ON item_from (copy_of) WHERE copy_of IS NOT NULL;
CREATE TABLE file_uses (                       -- this person used this file in this project
  code       text NOT NULL REFERENCES items,
  project_id text NOT NULL REFERENCES projects,
  person_id  text NOT NULL REFERENCES accounts,
  at         timestamptz NOT NULL DEFAULT now(),
  told_of    text REFERENCES items,             -- the newer one they were told about, so it is said once
  PRIMARY KEY (code, project_id, person_id)
);

CREATE TABLE item_names (                      -- files, commands, errors, symbols, acronyms
  code text NOT NULL REFERENCES items,
  kind text NOT NULL,
  name text NOT NULL,
  PRIMARY KEY (code, kind, name)
);
CREATE INDEX item_names_name ON item_names (kind, name);

CREATE TABLE item_asks (                       -- what somebody types when they need it. Searched, never shown
  code text NOT NULL REFERENCES items,
  kind text NOT NULL CHECK (kind IN ('saved','learned','copied')),
  n    smallint NOT NULL DEFAULT 0,             -- set by a trigger
  ask  text NOT NULL CHECK (char_length(ask) BETWEEN 3 AND 120),
  at   timestamptz NOT NULL DEFAULT now(),
  words tsvector GENERATED ALWAYS AS
    (to_tsvector('english', ask) || to_tsvector('indonesian', ask) || to_tsvector('simple', ask)) STORED,
  PRIMARY KEY (code, kind, n)
);
CREATE INDEX item_asks_words ON item_asks USING gin (words);

CREATE TABLE item_rests (                      -- 'because': its reason. 'except': what it is the exception to
  code      text NOT NULL REFERENCES items,
  on_code   text NOT NULL REFERENCES items,
  kind      text NOT NULL DEFAULT 'because' CHECK (kind IN ('because','except')),
  looked_at timestamptz NOT NULL DEFAULT now(), -- moves when an agent says it is still right
  PRIMARY KEY (code, on_code),
  CHECK (code <> on_code)
);
CREATE INDEX item_rests_on ON item_rests (on_code);

CREATE TABLE item_source (                     -- the failed command and the one that worked, taken by Cairn
  code    text NOT NULL REFERENCES items,
  kind    text NOT NULL CHECK (kind IN ('failed','worked','proof')),
  content text NOT NULL CHECK (char_length(content) <= 2048),
  at      timestamptz NOT NULL,
  PRIMARY KEY (code, kind)
);

CREATE TABLE item_held (                       -- where its advice was used, and how often that worked
  code       text NOT NULL REFERENCES items,
  project_id text NOT NULL REFERENCES projects,
  worked     integer NOT NULL DEFAULT 0,
  failed     integer NOT NULL DEFAULT 0,
  person_id  text NOT NULL REFERENCES accounts,
  version    text,
  at         timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (code, project_id)
);

CREATE TABLE item_alarms (                     -- a warning came and the command ran anyway
  code       text NOT NULL REFERENCES items,
  command    text NOT NULL,
  session_id text NOT NULL,
  worked     boolean NOT NULL,                   -- the first run after the warning
  at         timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (code, command, session_id)
);

CREATE TABLE item_origin (                     -- the complete record of 0.1, so nothing is lost
  code    text PRIMARY KEY REFERENCES items,
  old_id  text NOT NULL UNIQUE,
  record  jsonb NOT NULL,                       -- every column of the 0.1 memory
  links   jsonb NOT NULL,
  aliases jsonb NOT NULL,
  names   jsonb NOT NULL,
  votes   jsonb NOT NULL,
  usage   jsonb NOT NULL
);

CREATE TABLE item_vectors (
  code        text NOT NULL REFERENCES items,
  model       text NOT NULL,
  source_hash text NOT NULL,
  embedding   vector(384) NOT NULL,
  PRIMARY KEY (code, model)
);

CREATE TABLE pairs (                           -- two that disagree, or that somebody compared. Nearness alone never makes one
  pair_id    text PRIMARY KEY,
  older      text NOT NULL REFERENCES items,
  newer      text NOT NULL REFERENCES items,
  signs      text[] NOT NULL CHECK (cardinality(signs) > 0),   -- 'same command', 'same line', 'said by the agent', …
  state      text NOT NULL DEFAULT 'open' CHECK (state IN ('open','settled')),
  choice     text CHECK (choice IN ('replaces','same','both','unsure')),
  settled_by text REFERENCES accounts,
  settled_at timestamptz,
  CHECK (older <> newer),
  CHECK (state = 'open' OR choice IS NOT NULL)
);
CREATE UNIQUE INDEX pairs_once ON pairs (least(older, newer), greatest(older, newer));

CREATE TABLE item_log (                        -- never deleted, holds no text
  log_id     bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  code       text NOT NULL REFERENCES items,
  from_state text,
  to_state   text NOT NULL,
  reason     text,
  person_id  text,
  device_id  text,
  at         timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX item_log_code ON item_log (code, at);

-- WORK
CREATE TABLE works (
  code       text PRIMARY KEY CHECK (code ~ '^[a-z2-7]{4,5}$'),
  person_id  text NOT NULL REFERENCES accounts,
  project_id text REFERENCES projects,
  session_id text,
  checkout   text NOT NULL CHECK (checkout <> ''),  -- in a repository its branch and checkout, elsewhere the session
  worker     boolean NOT NULL DEFAULT false,     -- made by an agent that another agent started
  parent     text REFERENCES works,              -- the work it is a part of, when the harness says so
  goal       text NOT NULL CHECK (char_length(goal) BETWEEN 1 AND 240),
  next       text NOT NULL DEFAULT '' CHECK (char_length(next) <= 240),
  done       text[] NOT NULL DEFAULT '{}' CHECK (cardinality(done) <= 10),
  open       text[] NOT NULL DEFAULT '{}' CHECK (cardinality(open) <= 10),
  dead_end   text[] NOT NULL DEFAULT '{}' CHECK (cardinality(dead_end) <= 10),
  state      text NOT NULL DEFAULT 'active' CHECK (state IN ('active','quiet','done')),
  shared     boolean NOT NULL DEFAULT false,
  by_itself  boolean NOT NULL DEFAULT false,     -- Cairn read it from the session, and no agent has named it yet
  began_at   timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CHECK (parent <> code),
  CHECK (NOT shared OR project_id IS NOT NULL)
);
CREATE INDEX works_checkout ON works (project_id, checkout, updated_at DESC) WHERE state <> 'done';
CREATE INDEX works_open ON works (person_id, updated_at DESC) WHERE state <> 'done';
CREATE TABLE work_log (                        -- how it stood before each change
  log_id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  code   text NOT NULL REFERENCES works,
  was    jsonb NOT NULL,
  at     timestamptz NOT NULL DEFAULT now()
);

-- WHAT WAS SHOWN, AND WHAT CAIRN DID
CREATE TABLE deliveries (                      -- kept 7 days
  receipt    text NOT NULL,
  person_id  text NOT NULL REFERENCES accounts, -- the account of the device
  session_id text NOT NULL,
  code       text NOT NULL REFERENCES items,
  moment     text NOT NULL CHECK (moment IN ('opening','message','mistake','file','failed','search')),
  shown      boolean NOT NULL,
  reason     text,
  command    text,                             -- for a warning: which command it was for
  at         timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (receipt, code)
);
CREATE INDEX deliveries_session ON deliveries (person_id, session_id, code);
CREATE INDEX deliveries_age ON deliveries (at);

CREATE TABLE person_days (
  person_id     text NOT NULL REFERENCES accounts,
  day           date NOT NULL,
  shown         integer NOT NULL DEFAULT 0,
  warned        integer NOT NULL DEFAULT 0,
  avoided       integer NOT NULL DEFAULT 0,
  came_back     integer NOT NULL DEFAULT 0,
  had_to_search integer NOT NULL DEFAULT 0,
  said_wrong    integer NOT NULL DEFAULT 0,
  PRIMARY KEY (person_id, day)
);
CREATE TABLE help_days (                       -- does Cairn help? After a failed command: shown against held back
  day      date PRIMARY KEY,
  shown    integer NOT NULL DEFAULT 0,
  shown_ok integer NOT NULL DEFAULT 0,          -- the next try worked
  held     integer NOT NULL DEFAULT 0,
  held_ok  integer NOT NULL DEFAULT 0,
  shown_steps integer NOT NULL DEFAULT 0,       -- commands until it worked, at most 10 counted
  held_steps  integer NOT NULL DEFAULT 0
);
-- WHAT CAIRN LEARNS FROM COMMANDS. Nobody saves it, and no model reads it
CREATE TABLE errors (                          -- one error of one project, by a name that is the same on another day
  project_id text NOT NULL REFERENCES projects,
  error      text NOT NULL CHECK (error ~ '^[0-9a-f]{16}$'),
  command    text NOT NULL CHECK (char_length(command) BETWEEN 1 AND 200),
  line       text NOT NULL CHECK (char_length(line) <= 200),      -- the one line that says what went wrong
  first_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, error)
);
CREATE TABLE error_ends (                      -- one row for each session that met it
  project_id text NOT NULL,
  error      text NOT NULL,
  session_id text NOT NULL,
  person_id  text NOT NULL REFERENCES accounts,
  how        text NOT NULL DEFAULT 'open' CHECK (how IN ('open','again','changed')),  -- again: it worked without any change
  steps      smallint NOT NULL DEFAULT 0 CHECK (steps >= 0),      -- commands until it worked
  commands   text[] NOT NULL DEFAULT '{}' CHECK (cardinality(commands) <= 20),
  files      text[] NOT NULL DEFAULT '{}' CHECK (cardinality(files) <= 20),
  at         timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, error, session_id),
  FOREIGN KEY (project_id, error) REFERENCES errors,
  CONSTRAINT again_is_bare CHECK ((how = 'changed') = (cardinality(commands) + cardinality(files) > 0))
);
CREATE TABLE project_runs (                    -- commands that worked here, for one line at the start
  project_id   text NOT NULL REFERENCES projects,
  job          text NOT NULL CHECK (job IN ('test','build','lint','format','types','start','migrate')),
  command      text NOT NULL CHECK (char_length(command) BETWEEN 1 AND 200),
  sessions     integer NOT NULL DEFAULT 1,
  last_session text NOT NULL,
  bytes        integer NOT NULL,               -- length of its output, the last time
  last_at      timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, job, command)
);

CREATE TABLE repairs (                         -- the page Fixes. Holds no text of a memory
  repair_id text PRIMARY KEY,
  fault     text NOT NULL,
  place     text NOT NULL,
  did       text NOT NULL,
  worked    boolean,
  at        timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE start_links (                     -- one use, then worthless
  token_hash text PRIMARY KEY,
  kind       text NOT NULL CHECK (kind IN ('first_account','new_password')),
  expires_at timestamptz NOT NULL,
  used_at    timestamptz,
  told       jsonb                                -- what the install line did after it: the page shows it
);

-- WHO SPEAKS IN A SESSION. A beginning of 60 characters that three other sessions of 30 days also had is a template, and
-- people don't type those. So the fourth session of an orchestrator is known as a worker, whatever the text says
CREATE FUNCTION who_began() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
DECLARE words text := left(lower(btrim(regexp_replace(NEW.content, '\s+', ' ', 'g'))), 60);
BEGIN
  UPDATE sessions s SET beginning = words, worker = s.worker OR (char_length(words) = 60 AND 3 <= (
           SELECT count(*) FROM sessions o WHERE o.person_id = NEW.person_id AND o.session_id <> NEW.session_id
              AND o.beginning = words AND o.started_at > now() - interval '30 days'))
   WHERE s.person_id = NEW.person_id AND s.session_id = NEW.session_id AND s.beginning IS NULL;
  RETURN NULL;
END $$;
CREATE TRIGGER who_began AFTER INSERT ON observations FOR EACH ROW WHEN (NEW.kind = 'prompt') EXECUTE FUNCTION who_began();
