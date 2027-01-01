//! The older memories that lie nearest to a new one, and the two signs that open a pair.

use super::memory::{Goes, NEAR, near, pair};
use super::{Asker, Meaning, words};
use crate::Result;
use cairn_core::v2::memory::Save;
use cairn_core::v2::nearest::{LISTED, Shared, checked_key, is_negated, names};
use cairn_core::v2::reply::{Near, Saved, TopicSize};
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet};

/// How many near memories are asked for their topic when the new one has a topic of its own.
const TOPICS_FROM: usize = 10;
const TOPICS: usize = 3;
const STATES: [&str; 2] = ["current", "waiting"];

/// Fills `clash`, `nearest` and `near_topics`. Only memories that everybody who sees the answer may read are
/// compared: the access rules leave out all others.
pub(super) async fn list(
    db: &mut PgConnection,
    who: &Asker,
    goes: &Goes,
    save: &Save,
    meaning: Option<&Meaning>,
    saved: &mut Saved,
) -> Result<()> {
    let spaces = compared_with(db, who, goes).await?;
    let here = who.at.project.as_deref().or(goes.born_in.as_deref());
    let rows = sqlx::query(&format!(
        "SELECT {NEAR}, instead_of FROM items
          WHERE space_id = ANY($1) AND state = ANY($2) AND code <> $3 AND (only_project IS NULL OR only_project = $4)
            AND NOT EXISTS (SELECT 1 FROM pairs WHERE state = 'settled' AND $3 IN (older, newer) AND code IN (older, newer))"
    ))
    .bind(&spaces)
    .bind(STATES)
    .bind(&saved.code)
    .bind(here)
    .fetch_all(&mut *db)
    .await?;
    let older: Vec<(Near, Vec<String>)> = rows
        .iter()
        .map(|row| (near(row), row.get("instead_of")))
        .collect();

    for (other, sign) in signs(db, save, &older, &saved.code).await? {
        pair(db, who, &other.code, &saved.code, None, sign).await?;
        saved.clash.push(other);
    }

    let text = format!("{} {}", save.answer, save.topic);
    let words = words::words(db, &[&text]).await?.remove(0);
    let hits = words::hits(db, &words, &spaces, &STATES).await?;
    saved.rests_on = may_rest_on(db, save, &saved.code, &words).await?;
    let meanings = stands_out(db, meaning, &spaces).await?;
    let (mine, negated) = (names(&save.answer), is_negated(&save.answer));
    let clash: BTreeSet<&str> = saved
        .clash
        .iter()
        .map(|other| other.code.as_str())
        .collect();
    let mut points: Vec<(f64, &Near)> = older
        .iter()
        .map(|(other, _)| other)
        .filter(|other| !clash.contains(other.code.as_str()))
        .filter_map(|other| {
            let shared = hits
                .by_code
                .get(&other.code)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let near = Shared {
                words: shared.iter().map(|word| hits.rarity(*word)).collect(),
                same_topic: other.topic.eq_ignore_ascii_case(&save.topic),
                names: names(&other.answer).intersection(&mine).count(),
                negation: !shared.is_empty() && is_negated(&other.answer) != negated,
                meaning: meanings.get(&other.code).copied(),
            };
            Some((near.points()?, other))
        })
        .collect();
    points.sort_by(|(a, x), (b, y)| {
        b.total_cmp(a)
            .then(y.at.cmp(&x.at))
            .then(x.code.cmp(&y.code))
    });

    let is_new = !older
        .iter()
        .any(|(other, _)| other.topic.eq_ignore_ascii_case(&save.topic));
    if is_new {
        let mut sizes: BTreeMap<&str, u32> = BTreeMap::new();
        for (other, _) in &older {
            *sizes.entry(other.topic.as_str()).or_default() += 1;
        }
        let close: BTreeSet<&str> = points
            .iter()
            .take(TOPICS_FROM)
            .map(|(_, other)| other.topic.as_str())
            .collect();
        let mut topics: Vec<TopicSize> = close
            .into_iter()
            .filter(|topic| !topic.is_empty())
            .map(|topic| TopicSize {
                topic: topic.to_owned(),
                memories: sizes[topic],
            })
            .collect();
        topics.sort_by(|a, b| b.memories.cmp(&a.memories).then(a.topic.cmp(&b.topic)));
        topics.truncate(TOPICS);
        saved.near_topics = topics;
    }
    let room = LISTED.saturating_sub(saved.clash.len());
    saved.nearest = points
        .into_iter()
        .take(room)
        .map(|(_, other)| other.clone())
        .collect();
    Ok(())
}

/// Agents forget to name a reason. What they read in this session and what shares words with the new memory
/// may be one.
async fn may_rest_on(
    db: &mut PgConnection,
    save: &Save,
    code: &str,
    words: &[words::Word],
) -> Result<Vec<Near>> {
    if !save.because.is_empty() || save.replaces.is_some() {
        return Ok(Vec::new());
    }
    let seen: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT d.code FROM deliveries d JOIN items i USING (code)
          WHERE d.session_id = ctx('session') AND d.shown AND i.state = 'current' AND d.moment <> 'opening' AND d.code <> $1",
    )
    .bind(code)
    .fetch_all(&mut *db)
    .await?;
    if seen.is_empty() {
        return Ok(Vec::new());
    }
    let hits = words::hits_in(
        db,
        &seen.iter().map(String::as_str).collect::<Vec<_>>(),
        words,
    )
    .await?;
    let mut shared: Vec<(usize, &String)> = hits
        .by_code
        .iter()
        .map(|(code, held)| (held.len(), code))
        .filter(|(held, _)| *held >= 2)
        .collect();
    shared.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let codes: Vec<&String> = shared
        .into_iter()
        .take(LISTED)
        .map(|(_, code)| code)
        .collect();
    let rows = sqlx::query(&format!(
        "SELECT {NEAR} FROM items WHERE code = ANY($1) ORDER BY array_position($1, code)"
    ))
    .bind(&codes)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(near).collect())
}

/// The same space and every wider one that counts here.
async fn compared_with(db: &mut PgConnection, who: &Asker, goes: &Goes) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "WITH mine AS (SELECT space_id, kind FROM spaces WHERE space_id = $1),
              here AS (SELECT project_id, team_id FROM projects WHERE project_id = $2)
         SELECT space_id FROM mine
         UNION SELECT s.space_id FROM spaces s, here WHERE s.project_id = here.project_id AND (SELECT kind FROM mine) = 'me'
         UNION SELECT s.space_id FROM spaces s, here WHERE s.team_id = here.team_id
         UNION SELECT space_id FROM spaces WHERE kind = 'library'",
    )
    .bind(&goes.space)
    .bind(who.at.project.as_ref().or(goes.born_in.as_ref()))
    .fetch_all(db)
    .await?)
}

/// Two answers for one trigger: the same command in `instead_of`, or a check on the same key of the same file.
async fn signs(
    db: &mut PgConnection,
    save: &Save,
    older: &[(Near, Vec<String>)],
    code: &str,
) -> Result<Vec<(Near, &'static str)>> {
    let keys: BTreeSet<_> = save
        .check
        .iter()
        .filter_map(|check| checked_key(&check.path, check.has.as_deref()))
        .collect();
    let same_line: BTreeSet<String> = if keys.is_empty() {
        BTreeSet::new()
    } else {
        let paths: Vec<&str> = keys.iter().map(|(path, _)| path.as_str()).collect();
        let checks: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT code, path, has FROM item_checks WHERE lower(path) = ANY($1) AND code <> $2",
        )
        .bind(&paths)
        .bind(code)
        .fetch_all(db)
        .await?;
        checks
            .into_iter()
            .filter(|(_, path, has)| {
                checked_key(path, has.as_deref()).is_some_and(|key| keys.contains(&key))
            })
            .map(|(code, ..)| code)
            .collect()
    };
    let same_command = |commands: &[String]| {
        commands.iter().any(|old| {
            save.instead_of
                .iter()
                .any(|new| new.eq_ignore_ascii_case(old))
        })
    };
    Ok(older
        .iter()
        .filter_map(|(other, commands)| {
            if same_command(commands) {
                Some((other.clone(), "same command"))
            } else if same_line.contains(&other.code) {
                Some((other.clone(), "same line"))
            } else {
                None
            }
        })
        .collect())
}

/// How far each memory stands out from all others in its nearness to the new one, in standard deviations.
async fn stands_out(
    db: &mut PgConnection,
    meaning: Option<&Meaning>,
    spaces: &[String],
) -> Result<BTreeMap<String, f64>> {
    let Some(meaning) = meaning else {
        return Ok(BTreeMap::new());
    };
    let rows: Vec<(String, f64)> = sqlx::query_as(
        "SELECT v.code, max(1 - (v.embedding <=> asked::vector)) FROM item_vectors v JOIN items i USING (code), unnest($1::text[]) asked
          WHERE v.model = $2 AND v.source_hash <> '' AND i.space_id = ANY($3) AND i.state = ANY($4) GROUP BY v.code",
    )
    .bind(meaning.as_texts())
    .bind(&meaning.model)
    .bind(spaces)
    .bind(STATES)
    .fetch_all(db)
    .await?;
    let count = rows.len() as f64;
    let middle = rows.iter().map(|(_, near)| near).sum::<f64>() / count;
    let spread = (rows
        .iter()
        .map(|(_, near)| (near - middle).powi(2))
        .sum::<f64>()
        / count)
        .sqrt();
    if rows.len() < 3 || spread < 1e-9 {
        return Ok(BTreeMap::new());
    }
    Ok(rows
        .into_iter()
        .map(|(code, near)| (code, (near - middle) / spread))
        .collect())
}

/// A topic that differs only in case, plural or word form becomes the one that exists.
pub(super) async fn known_topic(db: &mut PgConnection, space: &str, topic: &str) -> Result<String> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT topic FROM items
          WHERE space_id = $1 AND state IN ('current', 'waiting')
            AND (lower(topic) = lower($2)
              OR (strip(to_tsvector('english', topic)) = strip(to_tsvector('english', $2)) AND to_tsvector('english', $2) <> '')
              OR (strip(to_tsvector('indonesian', topic)) = strip(to_tsvector('indonesian', $2)) AND to_tsvector('indonesian', $2) <> ''))
          GROUP BY topic ORDER BY count(*) DESC, topic LIMIT 1",
    )
    .bind(space)
    .bind(topic)
    .fetch_optional(db)
    .await?;
    Ok(found.unwrap_or_else(|| topic.to_owned()))
}
