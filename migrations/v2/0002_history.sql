-- The lock on history. What was known is never deleted, emptied or rewritten, by any login, the owner of
-- the tables included. It stops mistakes. An owner who means it can still switch a trigger off or drop a table.
-- Not locked: what was shown (kept 7 days), counts, vectors that a job makes again, uses of a file, and the
-- people, places and subjects that a memory can belong to.

CREATE FUNCTION keep_history() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'history: % on % is refused', TG_OP, TG_TABLE_NAME;
END $$;

DO $$ DECLARE t text; BEGIN
  -- Rows stay. Some of their columns may change
  FOREACH t IN ARRAY ARRAY['items','item_checks','item_rests','item_held','item_files','files','pairs','works',
                           'error_ends','project_runs'] LOOP
    EXECUTE format('CREATE TRIGGER keep_rows BEFORE TRUNCATE OR DELETE ON %I
                    FOR EACH STATEMENT EXECUTE FUNCTION keep_history()', t);
  END LOOP;
  -- Rows are only ever added
  FOREACH t IN ARRAY ARRAY['item_log','item_names','item_asks','item_source','item_alarms','item_origin','item_from',
                           'work_log','errors'] LOOP
    EXECUTE format('CREATE TRIGGER keep_rows BEFORE TRUNCATE OR DELETE OR UPDATE ON %I
                    FOR EACH STATEMENT EXECUTE FUNCTION keep_history()', t);
  END LOOP;
END $$;

-- A code always means the same words, from the same person. A new answer is a new memory
CREATE TRIGGER keep_words BEFORE UPDATE ON items FOR EACH ROW
  WHEN ((NEW.code, NEW.old_id, NEW.answer, NEW.topic, NEW.more, NEW.instead_of, NEW.proof, NEW.said, NEW.said_by,
         NEW.rule, NEW.stop, NEW.rule_from, NEW.saved_by, NEW.born_in, NEW.created_at) IS DISTINCT FROM
        (OLD.code, OLD.old_id, OLD.answer, OLD.topic, OLD.more, OLD.instead_of, OLD.proof, OLD.said, OLD.said_by,
         OLD.rule, OLD.stop, OLD.rule_from, OLD.saved_by, OLD.born_in, OLD.created_at))
  EXECUTE FUNCTION keep_history();

-- A new version of a file is a new memory. A blanked one stays blank
CREATE TRIGGER keep_file BEFORE UPDATE ON item_files FOR EACH ROW
  WHEN ((NEW.code, NEW.n, NEW.hash, NEW.name) IS DISTINCT FROM (OLD.code, OLD.n, OLD.hash, OLD.name)
        OR (OLD.blanked_at IS NOT NULL AND NEW.blanked_at IS NULL))
  EXECUTE FUNCTION keep_history();

-- How an error ended is written once
CREATE TRIGGER keep_end BEFORE UPDATE ON error_ends FOR EACH ROW
  WHEN (OLD.how <> 'open') EXECUTE FUNCTION keep_history();

-- Work changes until it is done, so how it stood before each change goes into work_log
CREATE FUNCTION log_work() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  EXECUTE format('INSERT INTO %I.work_log (code, was) VALUES ($1, $2)', TG_TABLE_SCHEMA) USING OLD.code, to_jsonb(OLD);
  RETURN NEW;
END $$;
CREATE TRIGGER log_work BEFORE UPDATE ON works FOR EACH ROW
  WHEN (OLD.* IS DISTINCT FROM NEW.*) EXECUTE FUNCTION log_work();
