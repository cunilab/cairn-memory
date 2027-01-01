//! The move from 0.1, on a made-up store with the worst that 0.1 allows: `v2_moved/world.sql`.

use cairn_store::testing::TestDb;
use cairn_store::v2::{Back, Moved};

struct World(TestDb);

impl World {
    async fn new() -> Option<Self> {
        let db = TestDb::new().await?;
        sqlx::raw_sql(include_str!("v2_moved/world.sql"))
            .execute(db.store.pool())
            .await
            .expect("the world of 0.1");
        db.store.migrate_v2().await.expect("add the 0.2.0 tables");
        Some(Self(db))
    }

    async fn moved() -> Option<Self> {
        let world = Self::new().await?;
        world.0.store.move_from_old().await.expect("the move");
        Some(world)
    }

    async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(&format!("SELECT ({sql})::text"))
            .fetch_one(self.0.store.pool())
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
            .unwrap_or_else(|| "nothing".to_owned())
    }

    /// The same check for each line: what the copy of an old memory is now.
    async fn is(&self, memory: &str, what: &str, expected: &str) {
        let sql = format!("SELECT {what} FROM items WHERE old_id = '{memory}'");
        assert_eq!(self.text(&sql).await, expected, "{memory}: {what}");
    }
}

const ROW: &str = "- 'embedding' - 'search_tsv'";

#[tokio::test]
async fn every_old_memory_is_there_and_can_be_rebuilt() {
    let Some(world) = World::new().await else {
        return;
    };
    let before = world
        .text(&format!("SELECT md5(string_agg((to_jsonb(m) {ROW})::text, '' ORDER BY memory_id)) FROM memories m"))
        .await;
    let all: usize = world
        .text("SELECT count(*) FROM memories")
        .await
        .parse()
        .unwrap();
    assert!(all > 440, "more than two groups: {all}");
    let done = world.0.store.move_from_old().await.unwrap();
    assert_eq!(done.memories, all);
    assert_eq!(done.works, 1);
    assert!(done.pairs > 5, "{done:?}");

    for (what, expected) in [
        ("SELECT (SELECT count(*) FROM items) = (SELECT count(*) FROM memories)", "true"),
        ("SELECT (SELECT count(DISTINCT old_id) FROM items) = (SELECT count(*) FROM memories)", "true"),
        (&format!("SELECT count(*) FROM memories m LEFT JOIN item_origin o ON o.old_id = m.memory_id
           WHERE to_jsonb(jsonb_populate_record(NULL::memories, o.record)) {ROW} IS DISTINCT FROM to_jsonb(m) {ROW}"), "0"),
        ("SELECT count(*) FROM links l WHERE NOT EXISTS (SELECT 1 FROM item_origin o WHERE o.old_id = l.source_id AND o.links @> jsonb_build_array(to_jsonb(l)))", "0"),
        ("SELECT count(*) FROM entities e WHERE NOT EXISTS (SELECT 1 FROM items i JOIN item_names n USING (code) WHERE i.old_id = e.memory_id AND (n.kind, n.name) = (e.kind, e.name))", "0"),
        ("SELECT (SELECT count(*) FROM item_asks WHERE kind = 'copied') = (SELECT count(*) FROM memory_aliases WHERE source = 'agent')", "true"),
        ("SELECT count(*) FROM items WHERE counts_from <> created_at OR created_at <> (SELECT created_at FROM memories WHERE memory_id = old_id)", "0"),
        ("SELECT count(*) FROM items i JOIN memories m ON m.memory_id = i.old_id WHERE (i.rule AND i.said_by IS DISTINCT FROM m.owner_id) OR i.saved_by <> m.owner_id", "0"),
        ("SELECT count(*) FROM items WHERE state IN ('replaced', 'retired') AND counts_to IS NULL", "0"),
        ("SELECT count(*) FROM items WHERE topic = '' OR lower(topic) IN ('fact', 'gotcha', 'decision', 'note', 'procedure')", "0"),
        // One line in the log for each, which says where it began.
        ("SELECT (SELECT count(*) FROM item_log WHERE from_state IS NULL) = (SELECT count(*) FROM items)", "true"),
    ] {
        assert_eq!(world.text(what).await, expected, "{what}");
    }
    // The old table is exactly as it was, for the way back.
    let after = world
        .text(&format!("SELECT md5(string_agg((to_jsonb(m) {ROW})::text, '' ORDER BY memory_id)) FROM memories m"))
        .await;
    assert_eq!(before, after);

    // Once. The next start does nothing, also when the work is done by then.
    sqlx::query("UPDATE works SET state = 'done'")
        .execute(world.0.store.pool())
        .await
        .unwrap();
    assert_eq!(
        world.0.store.move_from_old().await.unwrap(),
        Moved::default()
    );
    assert_eq!(world.text("SELECT count(*) FROM works").await, "1");
}

#[tokio::test]
async fn what_each_becomes() {
    let Some(world) = World::moved().await else {
        return;
    };
    for (memory, what, expected) in [
        (
            "mem_big",
            "char_length(more) > 16000 AND cardinality(proof) = 5 AND answer = repeat('t', 200)",
            "true",
        ),
        (
            "mem_lake",
            "space_id || ' ' || state || ' ' || rule || ' ' || born_in",
            "in_E current false E",
        ),
        ("mem_one", "space_id || ' ' || only_project", "me_ann B"),
        ("mem_two", "only_project", "nothing"),
        ("mem_part", "only_project", "nothing"),
        (
            "mem_rule",
            "rule || ' ' || for_role || ' ' || said_by || ' ' || heard_from",
            "true codex ann person",
        ),
        ("mem_rule", "only_project", "nothing"),
        ("mem_both", "for_role", "nothing"),
        (
            "mem_state",
            "state || ' ' || state_reason || ' ' || (more LIKE '%Pull request 68%')",
            "retired moved true",
        ),
        ("mem_hand", "state || ' ' || state_reason", "retired moved"),
        ("mem_log", "state || ' ' || state_reason", "retired moved"),
        (
            "mem_seen",
            "state || ' ' || state_reason",
            "waiting automated",
        ),
        ("mem_file", "topic", "store"),
        ("mem_abs", "topic", "Other"),
        ("mem_pin", "rule || ' ' || state", "true current"),
        (
            "mem_chat",
            "heard_from || ' ' || (space_id = (SELECT space_id FROM spaces WHERE kind = 'chat' AND chat_account = 'sari'))",
            "work true",
        ),
    ] {
        world.is(memory, what, expected).await;
    }
    // A chat keeps its place when its agent comes back.
    let same = "SELECT space_id = 'chat_' || left(encode(sha256(convert_to('sari ' || repeat('a', 64), 'UTF8')), 'hex'), 24) FROM spaces WHERE kind = 'chat'";
    assert_eq!(world.text(same).await, "true");
    for (what, expected) in [
        (
            "SELECT string_agg(DISTINCT space_id, ' ') FROM items WHERE (SELECT scope FROM memories WHERE memory_id = old_id) = 'global'",
            "library",
        ),
        // Each state of 0.1 has one of 0.2.0.
        (
            "SELECT string_agg(x, ', ' ORDER BY x) FROM (SELECT DISTINCT m.status || ' ' || i.state AS x FROM items i JOIN memories m ON m.memory_id = i.old_id) y",
            "active current, active disputed, active retired, active waiting, forgotten retired, held waiting, superseded replaced",
        ),
        (
            "SELECT count(*) FROM items i JOIN memories m ON m.memory_id = i.old_id WHERE m.kind IN ('status', 'handoff') AND m.pinned_at IS NULL AND i.state IN ('current', 'waiting') AND m.status = 'active'",
            "0",
        ),
        (
            "SELECT count(*) FROM items i JOIN usage_votes v ON v.memory_id = i.old_id WHERE v.vote = 'wrong' AND i.state = 'current'",
            "0",
        ),
        // A replaced one leads to the one that took its place.
        (
            "SELECT count(*) > 3 AND bool_and(n.created_at >= i.created_at) FROM items i JOIN items n ON n.code = i.replaced_by",
            "true",
        ),
        (
            "SELECT string_agg(DISTINCT s, ', ' ORDER BY s) FROM pairs, unnest(signs) s",
            "said so in 0.1, same words",
        ),
        (
            "SELECT (SELECT old_id FROM items WHERE code = older) || ' ' || state FROM pairs WHERE newer = (SELECT code FROM items WHERE old_id = 'mem_twin2') OR older = (SELECT code FROM items WHERE old_id = 'mem_twin2')",
            "mem_twin1 open",
        ),
        (
            "SELECT count(*) FROM pairs p JOIN items i ON i.code IN (p.older, p.newer) WHERE i.state IN ('retired', 'replaced')",
            "0",
        ),
        // An empty double leads to the project with the memories, and not when somebody would lose access by it.
        (
            "SELECT string_agg(project_id || ' ' || same_as, ', ') FROM projects WHERE same_as IS NOT NULL",
            "F E",
        ),
        (
            "SELECT concat_ws(' | ', person_id, project_id, checkout, goal, next, open, by_itself, state) FROM works",
            "ann | A | feat/cart@3f2a | Move the cart to the new API | write the tests | {\"who owns the old route?\"} | t | active",
        ),
    ] {
        assert_eq!(world.text(what).await, expected, "{what}");
    }
}

#[tokio::test]
async fn a_stopped_move_goes_on() {
    let Some(world) = World::new().await else {
        return;
    };
    let db = world.0.store.pool();
    // The third group meets a memory that can't be written.
    sqlx::raw_sql(
        "CREATE FUNCTION stop() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
           IF NEW.old_id = 'mem_goal' THEN RAISE EXCEPTION 'the power is out'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER stop BEFORE INSERT ON items FOR EACH ROW EXECUTE FUNCTION stop();",
    )
    .execute(db)
    .await
    .unwrap();
    let error = world.0.store.move_from_old().await.unwrap_err().to_string();
    assert!(error.contains("the power is out"), "{error}");
    let first: usize = world
        .text("SELECT count(*) FROM items")
        .await
        .parse()
        .unwrap();
    assert!(first > 0 && first.is_multiple_of(200), "{first}");
    assert_eq!(world.text("SELECT count(*) FROM pairs").await, "0");

    sqlx::raw_sql("DROP TRIGGER stop ON items")
        .execute(db)
        .await
        .unwrap();
    let done = world.0.store.move_from_old().await.unwrap();
    assert_eq!(
        world.text("SELECT count(*) FROM memories").await,
        (first + done.memories).to_string()
    );
    assert_eq!(done.works, 1);
    assert_eq!(world.text("SELECT count(*) FROM items i LEFT JOIN item_origin o USING (code) WHERE o.code IS NULL").await, "0");
}

#[tokio::test]
async fn a_new_server_has_nothing_to_move() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    db.store.migrate_v2().await.unwrap();
    for _ in 0..2 {
        assert_eq!(db.store.move_from_old().await.unwrap(), Moved::default());
    }
}

const ROWS: &str = "SELECT md5(string_agg((to_jsonb(m) - 'embedding' - 'search_tsv')::text, '' ORDER BY memory_id)) FROM memories m";

/// With every kind of place, and the worst store of 0.1 under it.
#[tokio::test]
async fn the_way_back_adds_and_never_touches_the_rest() {
    let Some(world) = World::moved().await else {
        return;
    };
    let store = &world.0.store;
    let before = world.text(ROWS).await;
    let links = "SELECT count(*) FROM links";
    let linked = world.text(links).await;
    assert_eq!(store.move_back().await.unwrap(), Back::default());
    assert_eq!(world.text(ROWS).await, before);
    assert_eq!(world.text(links).await, linked);

    sqlx::raw_sql(
        "INSERT INTO teams (team_id, name, created_by) VALUES ('t', 'Web', 'ann');
         UPDATE projects SET team_id = 't' WHERE project_id IN ('A', 'B');
         INSERT INTO teams (team_id, name, created_by) VALUES ('u', 'Nobody', 'ann');
         INSERT INTO spaces (space_id, kind, chat_hash, chat_account, place_kind) VALUES ('mail', 'chat', 'a thread', 'sari', 'mail');
         INSERT INTO items (code, space_id, only_project, rule, answer, said_by, state, state_reason, saved_by, answer_hash, until, counts_to, heard_from) VALUES
           ('teaa', 'team_t', NULL, true, 'Ask before a release.', 'ann', 'current', NULL, 'ann', 'h1', NULL, NULL, 'person'),
           ('tebb', 'team_u', NULL, false, 'Nobody works there.', NULL, 'current', NULL, 'ann', 'h2', NULL, NULL, 'work'),
           ('maaa', 'mail', NULL, false, 'The order comes on Friday.', NULL, 'waiting', 'unsure', 'sari', 'h3', NULL, NULL, 'outside'),
           ('onaa', 'me_ann', 'B', false, 'I test Beta on Mondays.', NULL, 'current', NULL, 'ann', 'h4', NULL, NULL, 'work'),
           ('unaa', 'in_B', NULL, false, 'The office is closed.', NULL, 'retired', 'until', 'ann', 'h5', current_date - 3, now(), 'work'),
           ('saaa', 'in_B', NULL, false, 'The same words.', NULL, 'current', NULL, 'ann', 'h6', NULL, NULL, 'work'),
           ('sbbb', 'in_B', NULL, false, 'The same words.', NULL, 'disputed', 'check', 'ann', 'h6', NULL, NULL, 'work');
         INSERT INTO item_asks (code, kind, ask) VALUES ('saaa', 'saved', 'which words'), ('saaa', 'learned', 'what words');
         INSERT INTO item_names (code, kind, name) VALUES ('saaa', 'error', 'E0425'), ('saaa', 'file', 'src/a.rs')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let done = store.move_back().await.unwrap();
    assert_eq!(
        (done.new, done.corrected, done.forgotten, done.other),
        (7, 0, 0, 0)
    );
    let old = format!("{ROWS} WHERE NOT starts_with(memory_id, 'mem_v2_')");
    assert_eq!(world.text(&old).await, before);
    for (memory, what, expected) in [
        // Each project of the team, and nobody else.
        (
            "mem_v2_teaa",
            "scope || ' ' || project_id || ' ' || kind || ' ' || status",
            "project A rule active",
        ),
        ("mem_v2_teaa_2", "scope || ' ' || project_id", "project B"),
        (
            "mem_v2_tebb",
            "scope || ' ' || owner_id || ' ' || coalesce(project_id, '-')",
            "personal ann -",
        ),
        (
            "mem_v2_maaa",
            "scope || ' ' || owner_id || ' ' || status || ' ' || (chat_id_hash ~ '^[0-9a-f]{64}$')",
            "personal sari held true",
        ),
        (
            "mem_v2_onaa",
            "scope || ' ' || project_id || ' ' || applies_here",
            "personal B true",
        ),
        (
            "mem_v2_unaa",
            "status || ' ' || (expires_at < now())",
            "active true",
        ),
        (
            "mem_v2_sbbb",
            "status || ' ' || stale_cause",
            "active missing",
        ),
        (
            "mem_v2_saaa",
            "(SELECT string_agg(text, ', ' ORDER BY ord) FROM memory_aliases a WHERE a.memory_id = m.memory_id)",
            "which words, what words, The same words",
        ),
        (
            "mem_v2_saaa",
            "(SELECT string_agg(kind || ' ' || name, ', ' ORDER BY kind) FROM entities e WHERE e.memory_id = m.memory_id)",
            "file src/a.rs, term E0425",
        ),
    ] {
        let sql = format!("SELECT {what} FROM memories m WHERE memory_id = '{memory}'");
        assert_eq!(world.text(&sql).await, expected, "{memory}: {what}");
    }

    // Forward again: nothing changed in 0.1, so nothing changes here.
    let states = "SELECT string_agg(code || state || coalesce(state_reason, '') || space_id, ' ' ORDER BY code) FROM items";
    let stood = world.text(states).await;
    assert_eq!(store.move_from_old().await.unwrap(), Moved::default());
    assert_eq!(world.text(states).await, stood);
    assert_eq!(
        world
            .text("SELECT count(*) FROM server_state WHERE key = 'v2_back'")
            .await,
        "0"
    );
}
