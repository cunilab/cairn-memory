//! `memory_search`: names, words and meaning, joined by rank.

use super::here::Here;
use super::recall::{order, ranked};
use super::{Asker, Meaning, V2, dress, words};
use crate::Result;
use cairn_core::v2::budget;
use cairn_core::v2::recall::{Item, Search, Told};
use cairn_core::v2::{Refusal, Why, memory};
use sqlx::{PgConnection, Row};
use std::collections::BTreeMap;

/// How much a long memory loses against a short one that holds the same words.
const LENGTH: f64 = 0.75;
const SATURATION: f64 = 1.2;
/// A check can break in the checkout, and then the next one comes.
const SPARE: usize = 2;

/// Where a search looks: here, in projects that the agent names, or in all of this person's places.
struct Places {
    spaces: Vec<String>,
    /// The project whose own-only memories count. None: of every project.
    project: Option<String>,
    everywhere: bool,
}

impl V2 {
    pub async fn search(
        &self,
        who: &Asker,
        search: &Search,
        meaning: Option<&Meaning>,
    ) -> Result<Told> {
        let query = search.query.as_deref().unwrap_or_default().trim();
        if query.len() > budget::QUERY {
            return Err(Refusal::new(
                Why::TooLong,
                format!(
                    "`query` has {} bytes, and at most {} fit.",
                    query.len(),
                    budget::QUERY
                ),
            )
            .into());
        }
        if query.is_empty()
            && !search.rules_only
            && search.topic.is_none()
            && search.about.is_none()
        {
            return Err(Refusal::new(
                Why::Validation,
                "Say what to look for in `query`, or name a `topic`.",
            )
            .into());
        }
        if let Some(day) = &search.as_of
            && !memory::is_day(day)
        {
            return Err(
                Refusal::new(Why::Validation, "`as_of` is a day such as 2026-11-30.").into(),
            );
        }
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let here = Here::find(db, who).await?;
        let places = places(db, who, &here, &search.projects).await?;
        let limit = search
            .limit
            .unwrap_or(budget::SEARCH_LIMIT)
            .clamp(1, budget::SEARCH_MOST);

        let pool = pool(db, search, &places).await?;
        let mut codes = match query.is_empty() {
            true => pool.iter().map(|it| it.code.clone()).collect(),
            false => found(db, query, &pool, meaning).await?,
        };
        if search.rules_only {
            // All of them, for others too: the opening sends an agent here when it left some out.
            let first = |code: &String| {
                !pool
                    .iter()
                    .any(|it| it.code == *code && here.is_for(it.role.as_deref()))
            };
            codes.sort_by_key(first);
        }
        let mut told = Told {
            receipt: cairn_core::id::new_id("rc"),
            of: codes.len(),
            most: limit,
            room: if search.rules_only {
                budget::PART
            } else {
                budget::SEARCH
            },
            ..Told::default()
        };
        told.all = pool.len();
        if search.rules_only && search.limit.is_none() {
            told.most = usize::MAX;
        }
        codes.truncate(told.most.saturating_add(SPARE));
        let items: Vec<(String, Item)> =
            dress::found(db, &here, &codes, search.as_of.is_some()).await?;
        told.items = items.into_iter().map(|(_, item)| item).collect();
        // Nothing but words was asked for, in this place.
        let plain = !query.is_empty()
            && !search.rules_only
            && search.as_of.is_none()
            && search.projects.is_empty()
            && search.topic.is_none()
            && search.about.is_none();
        if plain && who.at.private() {
            told.same = same_again(db, who, &places, query, search.since, &told.items).await?;
            let codes: Vec<&str> = pool.iter().map(|it| it.code.as_str()).collect();
            if told.same.is_empty() && strong(db, query, &codes).await?.len() < budget::FEW {
                told.lines
                    .extend(elsewhere(db, who, &here, &pool, query).await?);
            }
        }
        tx.commit().await?;
        Ok(told)
    }
}

impl V2 {
    /// Codes of what was saved in this time and fits the words, the replaced ones too. Only 0.1 asks so.
    pub(super) async fn search_between(
        &self,
        who: &Asker,
        search: &Search,
        (from, to): super::older::Between,
        meaning: Option<&Meaning>,
    ) -> Result<Vec<String>> {
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let here = Here::find(db, who).await?;
        let places = places(db, who, &here, &search.projects).await?;
        let rows = sqlx::query(
            "SELECT i.code, concat_ws(' ', i.answer, i.topic, (SELECT string_agg(f.name, ' ') FROM item_files f WHERE f.code = i.code)) AS text, i.for_role, length(i.words)::float8 AS length,
                    (extract(epoch FROM i.counts_from) * 1e6)::bigint AS since
               FROM items i WHERE i.space_id = ANY($1) AND (i.only_project IS NULL OR i.only_project = $2)
                AND i.state <> 'retired' AND ($3::float8 IS NULL OR i.created_at >= to_timestamp($3))
                AND ($4::float8 IS NULL OR i.created_at < to_timestamp($4) + interval '1 second') ORDER BY i.counts_from DESC, i.code",
        )
        .bind(&places.spaces)
        .bind(&places.project)
        .bind(from.map(|at| at as f64))
        .bind(to.map(|at| at as f64))
        .fetch_all(&mut *db)
        .await?;
        let pool: Vec<Candidate> = rows.iter().map(Candidate::read).collect();
        let query = search.query.as_deref().unwrap_or_default();
        let mut codes = found(db, query, &pool, meaning).await?;
        codes.truncate(budget::SEARCH_MOST);
        tx.commit().await?;
        Ok(codes)
    }
}

/// The same words again in this session, nothing new since then, and no memory that the agent hasn't got.
async fn same_again(
    db: &mut PgConnection,
    who: &Asker,
    places: &Places,
    query: &str,
    since: Option<i64>,
    items: &[Item],
) -> Result<Vec<String>> {
    let Some(since) = since.filter(|_| !items.is_empty()) else {
        return Ok(Vec::new());
    };
    let before: Vec<(String, Vec<String>, bool)> = sqlx::query_as(
        "SELECT d.command, array_agg(d.code), EXISTS (SELECT 1 FROM items i LEFT JOIN item_log l ON l.code = i.code AND l.at > min(d.at)
                   WHERE i.space_id = ANY($3) AND (i.created_at > min(d.at) OR l.code IS NOT NULL))
           FROM deliveries d WHERE d.person_id = $1 AND d.session_id = ctx('session') AND d.moment = 'search' AND d.shown
            AND d.command IS NOT NULL AND d.at >= to_timestamp($2) GROUP BY d.receipt, d.command ORDER BY max(d.at) DESC LIMIT 20",
    )
    .bind(&who.account)
    .bind(super::recall::after(Some(since)))
    .bind(&places.spaces)
    .fetch_all(&mut *db)
    .await?;
    let texts: Vec<&str> = std::iter::once(query)
        .chain(before.iter().map(|(query, ..)| query.as_str()))
        .collect();
    let mut words = words::words(db, &texts).await?.into_iter();
    let now = words.next().unwrap_or_default();
    for ((_, codes, news), then) in before.iter().zip(words) {
        let shared = now.iter().filter(|word| then.contains(word)).count() as f64;
        let most = now.len().max(then.len()) as f64;
        if !news
            && shared > 0.0
            && shared >= budget::SAME_WORDS * most
            && items.iter().all(|item| codes.contains(&item.code))
        {
            return Ok(items.iter().map(|item| item.code.clone()).collect());
        }
    }
    Ok(Vec::new())
}

/// Memories that are about the same, and don't only share a word with it.
async fn strong(db: &mut PgConnection, query: &str, codes: &[&str]) -> Result<Vec<String>> {
    let words = words::words(db, &[query]).await?.remove(0);
    if words.is_empty() || codes.is_empty() {
        return Ok(Vec::new());
    }
    let hits = words::hits_in(db, codes, &words).await?;
    let all: f64 = (0..words.len()).map(|word| hits.weight(word)).sum();
    let needs = budget::SHARED_WORDS.min(words.len());
    Ok(hits
        .by_code
        .iter()
        .filter(|(_, held)| {
            let shared: f64 = held.iter().map(|word| hits.weight(*word)).sum();
            held.len() >= needs && shared + 1e-9 >= budget::SHARE * all
        })
        .map(|(code, _)| code.clone())
        .collect())
}

/// What the other places of this person have about it, as a number for each. The agent asks for it or not.
async fn elsewhere(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
    pool: &[Candidate],
    query: &str,
) -> Result<Option<String>> {
    let all = places(db, who, here, &["all".to_owned()]).await?;
    let others: Vec<String> = self::pool(db, &Search::default(), &all)
        .await?
        .into_iter()
        .map(|it| it.code)
        .filter(|code| !pool.iter().any(|it| it.code == *code))
        .collect();
    let codes: Vec<&str> = others.iter().map(String::as_str).collect();
    let found = strong(db, query, &codes).await?;
    if found.is_empty() {
        return Ok(None);
    }
    let places: Vec<(String, i64)> = sqlx::query_as(
        "SELECT coalesce(p.name, CASE s.kind WHEN 'library' THEN 'the library' WHEN 'me' THEN 'for you alone' ELSE s.place_kind END), count(*)
           FROM items i JOIN spaces s USING (space_id) LEFT JOIN projects p USING (project_id)
          WHERE i.code = ANY($1) GROUP BY 1 ORDER BY 2 DESC, 1",
    )
    .bind(&found)
    .fetch_all(db)
    .await?;
    let named: Vec<String> = places
        .iter()
        .take(5)
        .map(|(name, n)| format!("{} {n}", cairn_core::v2::rows::one_line(name)))
        .collect();
    Ok(Some(format!(
        "{} more in your other places: {}. Ask with projects: all",
        found.len(),
        named.join(", ")
    )))
}

struct Candidate {
    code: String,
    text: String,
    role: Option<String>,
    length: f64,
    since: i64,
}

impl Candidate {
    fn read(row: &sqlx::postgres::PgRow) -> Self {
        Self {
            code: row.get("code"),
            text: row.get("text"),
            role: row.get("for_role"),
            length: row.get("length"),
            since: row.get("since"),
        }
    }
}

async fn places(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
    named: &[String],
) -> Result<Places> {
    if named.is_empty() {
        return Ok(Places {
            spaces: here.spaces.clone(),
            project: here.project.clone(),
            everywhere: false,
        });
    }
    if !who.at.private() {
        return Err(Refusal::new(
            Why::OthersCanRead,
            "Others read here, so only this chat is searched.",
        )
        .into());
    }
    if named.iter().any(|name| name == "all") {
        let spaces = sqlx::query_scalar(
            "SELECT space_id FROM spaces s LEFT JOIN projects p USING (project_id) WHERE p.project_id IS NULL OR NOT p.closed OR p.project_id = $1",
        )
        .bind(&here.project)
        .fetch_all(db)
        .await?;
        return Ok(Places {
            spaces,
            project: None,
            everywhere: true,
        });
    }
    if named.len() > 5 {
        return Err(Refusal::new(Why::TooLong, "`projects` holds at most 5, or `all`.").into());
    }
    let mut spaces = Vec::new();
    for name in named {
        spaces.push(format!(
            "in_{}",
            super::memory::named_project(db, name).await?
        ));
    }
    Ok(Places {
        spaces,
        project: None,
        everywhere: false,
    })
}

/// Everything that the filters leave. On an earlier day that is what counted then.
async fn pool(db: &mut PgConnection, search: &Search, places: &Places) -> Result<Vec<Candidate>> {
    let rows = sqlx::query(
        "SELECT i.code, concat_ws(' ', i.answer, i.topic, (SELECT string_agg(f.name, ' ') FROM item_files f WHERE f.code = i.code)) AS text, i.for_role, length(i.words)::float8 AS length,
                (extract(epoch FROM i.counts_from) * 1e6)::bigint AS since
           FROM items i
          WHERE (i.space_id = ANY($1) OR ($3 AND i.code IN (SELECT code FROM item_files)))
            AND ($3 OR i.only_project IS NULL OR i.only_project = $2 OR 'in_' || i.only_project = ANY($1))
            AND ($4::text IS NULL OR lower(i.topic) = lower($4)) AND ($5::text IS NULL OR i.about = lower($5)) AND (i.rule OR NOT $6)
            AND CASE WHEN $7::text IS NULL THEN i.state IN ('current','waiting','disputed')
                     ELSE i.counts_from::date <= $7::date AND (i.counts_to IS NULL OR i.counts_to::date > $7::date) AND i.state <> 'waiting' END
          ORDER BY i.counts_from DESC, i.code",
    )
    .bind(&places.spaces)
    .bind(&places.project)
    .bind(places.everywhere)
    .bind(&search.topic)
    .bind(&search.about)
    .bind(search.rules_only)
    .bind(&search.as_of)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(Candidate::read).collect())
}

/// Each way ranks its own finds, and a memory that stands high in two comes before one that stands high in one.
async fn found(
    db: &mut PgConnection,
    query: &str,
    pool: &[Candidate],
    meaning: Option<&Meaning>,
) -> Result<Vec<String>> {
    let names = cairn_core::v2::nearest::names(query);
    let asked: Vec<String> = query
        .split_whitespace()
        .map(|word| word.trim_matches(['`', ',', '.']).to_lowercase())
        .collect();
    let mut by_name: BTreeMap<String, f64> = BTreeMap::new();
    for it in pool {
        // Its own code is the strongest name.
        let own = if asked.contains(&it.code) { 100.0 } else { 0.0 };
        let same = if names.is_empty() {
            0
        } else {
            cairn_core::v2::nearest::names(&it.text)
                .intersection(&names)
                .count()
        };
        if own + same as f64 > 0.0 {
            by_name.insert(it.code.clone(), own + same as f64);
        }
    }
    let words = words::words(db, &[query]).await?.remove(0);
    let codes: Vec<&str> = pool.iter().map(|it| it.code.as_str()).collect();
    let hits = words::hits_in(db, &codes, &words).await?;
    let average = pool.iter().map(|it| it.length).sum::<f64>() / pool.len().max(1) as f64;
    let mut by_word: BTreeMap<String, f64> = BTreeMap::new();
    for it in pool {
        if let Some(held) = hits.by_code.get(&it.code) {
            let length = SATURATION * (1.0 - LENGTH + LENGTH * it.length / average.max(1.0));
            let weight: f64 = held.iter().map(|word| hits.weight(*word)).sum();
            by_word.insert(
                it.code.clone(),
                weight * (1.0 + SATURATION) / (1.0 + length),
            );
        }
    }
    let mut lists = vec![order(&by_name), order(&by_word)];
    lists.extend(super::meaning::nearest(db, &codes, meaning).await?);
    let joined = words::join(&lists);
    let points: BTreeMap<&str, f64> = joined
        .iter()
        .map(|(code, points)| (code.as_str(), *points))
        .collect();
    let since = pool.iter().map(|it| (it.code.clone(), it.since)).collect();
    Ok(ranked(&points, &since))
}
