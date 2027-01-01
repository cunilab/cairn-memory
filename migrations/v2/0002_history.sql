-- The lock on history. What was known is never deleted, emptied or rewritten, by any login, the owner of
-- the tables included. It stops mistakes. An owner who means it can still switch a trigger off or drop a table.
-- Not locked: what was shown (kept 7 days), counts, vectors that a job makes again, uses of a file, and the
-- people, places and subjects that a memory can belong to.

-- The one exception: the characters of a leaked secret (0005_powers.sql). It counts only inside the few functions that
-- blank them, because these run as the owner of the tables. Whoever else sets this changes nothing by it
CREATE FUNCTION blanking() RETURNS boolean LANGUAGE sql STABLE
  RETURN coalesce(current_setting('cairn.blank', true), '') = 'yes'
     AND current_user = (SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid = 'items'::regclass);

CREATE FUNCTION keep_history() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'history: % on % is refused', TG_OP, TG_TABLE_NAME;
END $$;

DO $$ DECLARE t text; BEGIN
  -- Rows stay. Some of their columns may change
  FOREACH t IN ARRAY ARRAY['items','item_checks','item_rests','item_held','item_files','files','pairs','works','error_ends','project_runs',
                           'item_log','item_names','item_asks','item_source','item_alarms','item_origin','item_from','work_log','errors'] LOOP
    EXECUTE format('CREATE TRIGGER keep_rows BEFORE TRUNCATE OR DELETE ON %I
                    FOR EACH STATEMENT EXECUTE FUNCTION keep_history()', t);
  END LOOP;
  -- Rows are only ever added
  FOREACH t IN ARRAY ARRAY['item_log','item_names','item_asks','item_source','item_alarms','item_origin','item_from','work_log','errors'] LOOP
    EXECUTE format('CREATE TRIGGER keep_same BEFORE UPDATE ON %I
                    FOR EACH STATEMENT WHEN (NOT blanking()) EXECUTE FUNCTION keep_history()', t);
  END LOOP;
END $$;

-- A code always means the same words, from the same person. A new answer is a new memory
CREATE TRIGGER keep_words BEFORE UPDATE ON items FOR EACH ROW
  WHEN ((NEW.code, NEW.old_id, NEW.answer, NEW.topic, NEW.more, NEW.instead_of, NEW.proof, NEW.said, NEW.said_by,
         NEW.rule, NEW.stop, NEW.rule_from, NEW.saved_by, NEW.born_in, NEW.created_at, NEW.only_project, NEW.other_speaker,
         NEW.about, NEW.about_version, NEW.general, NEW.until) IS DISTINCT FROM
        (OLD.code, OLD.old_id, OLD.answer, OLD.topic, OLD.more, OLD.instead_of, OLD.proof, OLD.said, OLD.said_by,
         OLD.rule, OLD.stop, OLD.rule_from, OLD.saved_by, OLD.born_in, OLD.created_at, OLD.only_project, OLD.other_speaker,
         OLD.about, OLD.about_version, OLD.general, OLD.until) AND NOT blanking())
  EXECUTE FUNCTION keep_history();

-- A new version of a file is a new memory. A blanked one stays blank
CREATE TRIGGER keep_file BEFORE UPDATE ON item_files FOR EACH ROW
  WHEN ((NEW.code, NEW.n, NEW.hash) IS DISTINCT FROM (OLD.code, OLD.n, OLD.hash) OR (NEW.name <> OLD.name AND NOT blanking())
        OR (OLD.blanked_at IS NOT NULL AND NEW.blanked_at IS NULL))
  EXECUTE FUNCTION keep_history();

-- How an error ended is written once
CREATE TRIGGER keep_end BEFORE UPDATE ON error_ends FOR EACH ROW
  WHEN (OLD.how <> 'open' AND NOT blanking()) EXECUTE FUNCTION keep_history();

-- Work changes until it is done, so how it stood before each change goes into work_log. The function runs as the owner,
-- because nobody else may write there, and remembers this search path: with temporary tables last, none can catch the line
SELECT set_config('search_path', quote_ident(current_schema()) || ', public, pg_temp', true);
CREATE FUNCTION log_work() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path FROM CURRENT AS $$
BEGIN
  INSERT INTO work_log (code, was) VALUES (OLD.code, to_jsonb(OLD));
  RETURN NEW;
END $$;
CREATE TRIGGER log_work BEFORE UPDATE ON works FOR EACH ROW
  WHEN (OLD.* IS DISTINCT FROM NEW.* AND NOT blanking()) EXECUTE FUNCTION log_work();
