set search_path=cairn,public; set session_replication_role=replica;
insert into accounts(person_id,email,password_hash) select 'p'||g,'p'||g||'@x','x' from generate_series(1,50) g;
insert into projects(project_id,owner_id,repository,name) select 'P'||g,'p1','r/'||g,'P'||g from generate_series(1,200) g;
insert into project_members select 'P'||g,'p'||(1+(g*k)%50) from generate_series(1,200) g, generate_series(1,5) k on conflict do nothing;
insert into project_members select 'P'||g,'p1' from generate_series(1,5) g on conflict do nothing;
insert into spaces(space_id,kind,person_id) select 'me'||g,'me','p'||g from generate_series(1,50) g;
insert into spaces(space_id,kind,project_id) select 'sp'||g,'project','P'||g from generate_series(1,200) g;
insert into spaces(space_id,kind) values('lib','library');
insert into spaces(space_id,kind,chat_hash,chat_account,place_kind) select 'c'||g,'chat','c'||g,'p'||(1+g%50),'chat' from generate_series(1,100) g;
create temp table codes as select row_number() over () n, c from (select a||b||d||e as c from unnest(string_to_array('a b c d e f g h i j k l m n o p q r s t u v w x y z',' ')) a, unnest(string_to_array('a b c d e f g h i j k l m n o p q r s t u v w x y z',' ')) b, unnest(string_to_array('a b c d e f g h i j k l m n o p q r s t u v w x y z',' ')) d, unnest(string_to_array('a b c d e f g h i j k l m n o p q r s t u v w x y z',' ')) e limit 200000) x;
insert into items(code,space_id,answer,topic,state,saved_by,answer_hash,born_in,replaced_by)
 select c, case when n%50=0 then 'lib' else 'sp'||(1+n%200) end, 'The gateway number '||n||' takes '||(n%97)||' MB when '||md5(n::text), 'topic '||(n%300),
        case when n<=5000 or n%40=0 then 'current' else 'replaced' end, 'p'||(1+n%50), c, 'P'||(1+n%200), case when n<=5000 or n%40=0 then null else 'aaaa' end from codes;
insert into item_checks(code,n,path,has) select c,1,'src/f'||(n%1000)||'.rs','x' from codes where n%4=0;
insert into item_names(code,kind,name) select c,'file','src/f'||(n%1000)||'.rs' from codes where n%4=0;
insert into item_names(code,kind,name) select c,'command','cmd '||(n%5000) from codes;
analyze;
