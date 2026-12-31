set search_path=cairn,public; set jit=off; set statement_timeout="20s";
begin; set local role cairn_app; set local cairn.account='p1'; set local cairn.person='p1'; set local cairn.audience='alone';
\timing on
\echo -- warm
select count(*) from items where state='current';
\echo -- all current that I may read
select count(*) from items where state='current';
\echo -- everything I may read
select count(*) from items;
\echo -- one by code
select count(*) from items where code='aaab';
select count(*) from items where code='aaab';
\echo -- full text among current
select count(*) from items where state='current' and words @@ websearch_to_tsquery('english','gateway 42 MB');
\echo -- names: a command
select count(*) from item_names where kind='command' and name='cmd 7';
\echo -- names: a file
select count(*) from item_names where kind='file' and name='src/f8.rs';
\echo -- all checks I may read
select count(*) from item_checks;
\echo -- log of one
select count(*) from item_log where code='aaab';
commit;
