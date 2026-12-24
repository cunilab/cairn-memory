ALTER TABLE sessions
    ADD COLUMN run_generation bigint NOT NULL DEFAULT 1,
    ADD COLUMN close_provenance text CHECK (close_provenance IN ('sweep', 'explicit', 'unknown')),
    ADD COLUMN run_nudge_asked boolean,
    ADD COLUMN run_nudge_saved boolean;

-- Tagged servers still update ended_at on an upgraded schema. Preserve the transition while
-- withholding provenance they cannot establish.
CREATE FUNCTION cairn_track_historical_run() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.ended_at IS DISTINCT FROM OLD.ended_at
       AND NEW.run_generation = OLD.run_generation
       AND NEW.close_provenance IS NOT DISTINCT FROM OLD.close_provenance THEN
        NEW.close_provenance := 'unknown';
        IF NEW.ended_at IS NULL THEN
            NEW.run_generation := OLD.run_generation + 1;
            NEW.run_nudge_asked := NULL;
            NEW.run_nudge_saved := NULL;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER track_historical_run BEFORE UPDATE OF ended_at ON sessions
    FOR EACH ROW EXECUTE FUNCTION cairn_track_historical_run();

CREATE SEQUENCE observation_order_seq;
ALTER TABLE observations ADD COLUMN observation_order bigint;
ALTER TABLE observations ALTER COLUMN observation_order SET DEFAULT nextval('observation_order_seq');
ALTER SEQUENCE observation_order_seq OWNED BY observations.observation_order;
CREATE INDEX observations_session_order_idx ON observations
    (person_id, session_id, observation_order NULLS FIRST, captured_at, event_id);
