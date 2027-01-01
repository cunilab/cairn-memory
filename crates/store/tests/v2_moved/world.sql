-- Memories as 0.1 allows them, worst cases included. All made up.
INSERT INTO accounts(person_id,email,password_hash,is_admin) VALUES ('ann','ann@example.test','!',true),('sari','sari@example.test','!',false),('budi','budi@example.test','!',false);
INSERT INTO projects(project_id,owner_id,repository,name) VALUES ('A','ann','h/o/a','Acme Shop'),('B','ann','h/o/b','Beta API'),('C','sari','h/o/c','Client Work'),('D','budi','h/o/d','Delta');
INSERT INTO project_members(project_id,person_id) VALUES ('A','ann'),('B','ann'),('B','sari'),('C','sari'),('C','ann'),('D','budi');
INSERT INTO sessions(person_id,session_id,project_id) VALUES ('ann','s1','A');
CREATE TEMP TABLE g AS SELECT row_number() OVER (ORDER BY k, s, o, i) n, k, s, o FROM
  unnest(ARRAY['decision','rule','gotcha','procedure','fact','preference','note','handoff','status']) k,
  unnest(ARRAY['active','superseded','forgotten','held']) s, unnest(ARRAY['agent','system']) o, generate_series(1,6) i;
INSERT INTO memories(memory_id,owner_id,project_id,scope,kind,title,summary,reason,detail,fields,evidence,evidence_hash,identity_hash,status,origin,rank,created_at,repo_branch,stale_cause,applies_when,proof_count)
SELECT 'mem_'||lpad(n::text,6,'0'), CASE WHEN n%3=0 THEN 'sari' ELSE 'ann' END,
  CASE WHEN k='preference' THEN NULL WHEN n%4=0 THEN NULL ELSE 'B' END,
  CASE WHEN k='preference' OR n%4=0 THEN CASE WHEN n%8=0 AND k IN('rule','gotcha') THEN 'global' ELSE 'personal' END ELSE 'project' END,
  k,'Title '||n||' about `cargo test`','Summary '||n||' '||repeat('word ',(n%60)::int),'Reason '||n,'Detail '||n||E'\nline two',
  jsonb_build_object('symptom','symptom '||n,'steps',jsonb_build_array('one '||n,'two')),
  coalesce((SELECT array_agg('evidence '||n||'-'||i) FROM generate_series(1,(n%21)::int) i),'{}'),'h'||n,'i'||n,s,o,
  CASE WHEN o='system' AND n%2=0 THEN 'candidate' ELSE 'normal' END, now()-(n%90)*interval '1 day','main',
  CASE WHEN n%17=0 AND s='active' THEN 'feedback' END, CASE WHEN n%9=0 THEN '{"commands":["npm test"],"agents":["codex"]}'::jsonb END, 1+(n%4)
FROM g WHERE NOT (o='system' AND (SELECT array_agg(1))IS NULL);
UPDATE memories SET evidence='{}' WHERE evidence IS NULL;
-- the largest memory that 0.1.24 accepts
INSERT INTO memories(memory_id,owner_id,project_id,scope,kind,title,summary,reason,detail,fields,evidence,evidence_hash,identity_hash)
VALUES('mem_big','ann','A','project','gotcha',repeat('t',200),repeat('s',1000),repeat('r',1000),repeat('d',8000),
 jsonb_build_object('symptom',repeat('x',1000),'cause',repeat('y',1000),'fix',repeat('z',1000)),(SELECT array_agg(repeat('e',300)) FROM generate_series(1,20)),'hb','ib');
-- two people saved the same sentence in one project: 0.1 keeps both
INSERT INTO memories(memory_id,owner_id,project_id,scope,kind,title,summary,evidence_hash,identity_hash) VALUES
 ('mem_twin1','ann','B','project','fact','Port','Staging runs on port 4100.','h','tw'),('mem_twin2','sari','B','project','fact','Port','Staging runs on port 4100.','h','tw');
INSERT INTO links(source_id,target_id,relation,origin) SELECT 'mem_'||lpad(n::text,6,'0'),'mem_'||lpad((n+1)::text,6,'0'),
  (ARRAY['relates','causes','fixes','depends_on','supersedes','contradicts'])[1+n%6],'agent' FROM g WHERE n<430;
INSERT INTO memory_aliases(memory_id,ord,source,text) SELECT 'mem_'||lpad(n::text,6,'0'),0,'agent','question '||n FROM g WHERE n%5=0;
INSERT INTO entities SELECT 'mem_'||lpad(n::text,6,'0'),'command','cargo test' FROM g;
INSERT INTO usage(memory_id,fetched,helpful,wrong) SELECT 'mem_'||lpad(n::text,6,'0'),n%7,n%3,0 FROM g WHERE n%2=0;
INSERT INTO usage_votes(memory_id,person_id,vote) SELECT 'mem_'||lpad(n::text,6,'0'),'sari',CASE WHEN n%30=0 THEN 'wrong' ELSE 'helpful' END FROM g WHERE n%6=0;
-- what the live server of December 30 showed: doubles, project facts among the personal ones, old states of work, notes that Cairn wrote
INSERT INTO projects(project_id,owner_id,repository,name) VALUES ('E','ann','local:lake','lake'),('F','ann','local:lake','lake'),('G','ann','local:lake','lake'),('H','ann','h/o/lake','lake');
INSERT INTO project_members(project_id,person_id) VALUES ('E','ann'),('F','ann'),('G','ann'),('G','budi'),('H','ann');
INSERT INTO memories(memory_id,owner_id,project_id,scope,kind,title,summary,evidence_hash,identity_hash,origin,rank,applies_when) VALUES
 ('mem_lake','ann','E','project','fact','Depth','The lake is 12 m deep.','h','lc0','agent','normal',NULL),
 ('mem_one','ann',NULL,'personal','fact','Colors of beta api','The buttons of Beta API are green.','h','lc1','agent','normal',NULL),
 ('mem_two','ann',NULL,'personal','fact','Colors','Beta API is green, Acme Shop is blue.','h','lc2','agent','normal',NULL),
 ('mem_part','ann',NULL,'personal','fact','Colors','AlphaBeta APIs are red.','h','lc3','agent','normal',NULL),
 ('mem_rule','ann',NULL,'personal','rule','Ask first','Ask before you change Beta API.','h','lc4','agent','normal','{"agents":["Codex"]}'),
 ('mem_both','ann',NULL,'personal','rule','Ask twice','Ask twice.','h','lc5','agent','normal','{"agents":["codex","claude"]}'),
 ('mem_state','ann','E','project','status','Pull request 68 waits','13 decisions, 2 open.','h','lc6','agent','normal',NULL),
 ('mem_hand','ann','E','personal','handoff','Handoff: main','Task: You are a worker started by another agent. 0 open items.','h','lc7','system','normal',NULL),
 ('mem_log','ann','E','project','note','Session 2026-12-08 on main','Changed files: a.rs','h','lc8','system','candidate',NULL),
 ('mem_seen','ann','E','project','gotcha','df -h failed until hook.rs changed','df -h failed until hook.rs changed','h','lc9','system','candidate',NULL),
 ('mem_file','ann','E','project','fact','Stats','Totals are made here.','h','lc10','agent','normal',NULL),
 ('mem_abs','ann','E','project','fact','Folder','Notes lie on another disk.','h','lc11','agent','normal',NULL);
INSERT INTO usage(memory_id,fetched,shown) VALUES ('mem_seen',0,2);
INSERT INTO entities VALUES ('mem_file','file','crates/store/src/stats.rs'),('mem_abs','file','D:/notes/a.md');
-- a chat, a pinned status, and handoffs: one that says what it is about, one of a person without a goal, and an old one
INSERT INTO memories(memory_id,owner_id,project_id,scope,kind,title,summary,evidence_hash,identity_hash,origin,rank,chat_id_hash,pinned_at,repo_branch,repo_worktree,fields,created_at,updated_at) VALUES
 ('mem_chat','sari',NULL,'personal','fact','Trip','The bus leaves at nine.','h','lc12','agent','normal',repeat('a',64),NULL,NULL,NULL,'{}',now(),now()),
 ('mem_pin','ann','A','project','status','Freeze','No releases this week.','h','lc13','agent','normal',NULL,now(),NULL,NULL,'{}',now(),now()),
 ('mem_goal','ann','A','personal','handoff','Handoff: feat/cart','Task: Move the cart to the new API. Next: write the tests. 1 open item.','h','lc14','system','normal',NULL,NULL,'feat/cart','3f2a','{"next_steps":["Next: write the tests"],"open_questions":["Open: who owns the old route?"]}',now()-interval '3 days',now()-interval '3 days'),
 ('mem_before','ann','A','personal','handoff','Handoff: main','Task: Move the login page. 0 open items.','h','lc15','system','normal',NULL,NULL,'main','3f2a','{}',now()-interval '5 days',now()-interval '5 days'),
 ('mem_greet','sari','C','personal','handoff','Handoff: main','Task: hello there. 0 open items.','h','lc16','system','normal',NULL,NULL,'main','3f2a','{}',now(),now()),
 ('mem_long','budi','D','personal','handoff','Handoff: main','Task: Rewrite the whole parser. 0 open items.','h','lc17','system','normal',NULL,NULL,'main','3f2a','{}',now()-interval '20 days',now()-interval '20 days');
