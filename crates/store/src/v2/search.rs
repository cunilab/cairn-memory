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
        if search.rules_only && search.limit.is_none() {
            told.most = usize::MAX;
        }
        codes.truncate(told.most.saturating_add(SPARE));
        let items: Vec<(String, Item)> =
            dress::found(db, &here, &codes, search.as_of.is_some()).await?;
        told.items = items.into_iter().map(|(_, item)| item).collect();
        tx.commit().await?;
        Ok(told)
    }
}

struct Candidate {
    code: String,
    text: String,
    role: Option<String>,
    length: f64,
    since: i64,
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
        "SELECT i.code, i.answer || ' ' || i.topic AS text, i.for_role, length(i.words)::float8 AS length,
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
    Ok(rows
        .iter()
        .map(|row| Candidate {
            code: row.get("code"),
            text: row.get("text"),
            role: row.get("for_role"),
            length: row.get("length"),
            since: row.get("since"),
        })
        .collect())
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
