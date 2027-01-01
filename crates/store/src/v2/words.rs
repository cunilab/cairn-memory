//! Shared words. PostgreSQL makes the word forms, in English and Indonesian. Which memories hold them is
//! counted among the ones this person may read, so a word that is rare for them weighs much.

use super::here::Here;
use crate::Result;
use cairn_core::retrieve::language::is_function_word;
use sqlx::PgConnection;
use std::collections::BTreeMap;

/// One word of a text, as its English and its Indonesian stem. Words that every sentence has are left out.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Word {
    pub english: String,
    pub indonesian: String,
}

impl Word {
    /// Searches the answer and the topic of a memory, not its `more`.
    fn query(&self) -> String {
        let quoted = |stem: &str| format!("'{}':A", stem.replace('\\', "\\\\").replace('\'', "''"));
        format!("{} | {}", quoted(&self.english), quoted(&self.indonesian))
    }
}

/// The words of each text in order. A word that comes twice, or in two forms, counts once.
pub(crate) async fn words(db: &mut PgConnection, texts: &[&str]) -> Result<Vec<Vec<Word>>> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT o, e.l, i.l FROM unnest($1::text[]) WITH ORDINALITY x (t, o)
           CROSS JOIN LATERAL (SELECT u.lexeme AS l, unnest(u.positions) AS p FROM unnest(to_tsvector('english', t)) u) e
           JOIN LATERAL (SELECT u.lexeme AS l, unnest(u.positions) AS p FROM unnest(to_tsvector('indonesian', t)) u) i USING (p)
          ORDER BY o, p",
    )
    .bind(texts)
    .fetch_all(db)
    .await?;
    let mut found: Vec<Vec<Word>> = vec![Vec::new(); texts.len()];
    for (text, english, indonesian) in rows {
        let words = &mut found[text as usize - 1];
        if is_function_word(&english) || is_function_word(&indonesian) {
            continue;
        }
        let known = |word: &Word| {
            [&word.english, &word.indonesian]
                .iter()
                .any(|stem| **stem == english || **stem == indonesian)
        };
        if !words.iter().any(known) {
            words.push(Word {
                english,
                indonesian,
            });
        }
    }
    Ok(found)
}

/// Which of `words` each memory of the pool holds, and how many memories the pool has. `pool` is SQL that
/// selects `code` and `words`, and may use the parameters from `$2` on.
pub(crate) struct Hits {
    pub size: usize,
    /// How many memories hold each word.
    pub with: Vec<usize>,
    pub by_code: BTreeMap<String, Vec<usize>>,
}

impl Hits {
    /// How much a word says here, from 0 to 1.
    pub fn rarity(&self, word: usize) -> f64 {
        cairn_core::v2::nearest::rarity(self.size, self.with[word])
    }

    /// The same without a top: what two stores have isn't compared.
    pub fn weight(&self, word: usize) -> f64 {
        (1.0 + self.size as f64 / self.with[word].max(1) as f64).ln()
    }
}

pub(crate) async fn hits(
    db: &mut PgConnection,
    words: &[Word],
    spaces: &[String],
    states: &[&str],
) -> Result<Hits> {
    let queries: Vec<String> = words.iter().map(Word::query).collect();
    let rows: Vec<(Option<String>, Vec<i64>, i64)> = sqlx::query_as(
        "WITH pool AS MATERIALIZED (SELECT code, words FROM items WHERE space_id = ANY($2) AND state = ANY($3)),
              asked AS MATERIALIZED (SELECT o, q::tsquery AS q FROM unnest($1::text[]) WITH ORDINALITY x (q, o))
         SELECT p.code, array_agg(a.o), 0::bigint FROM pool p JOIN asked a ON p.words @@ a.q GROUP BY p.code
         UNION ALL SELECT NULL, '{}', count(*) FROM pool",
    )
    .bind(&queries)
    .bind(spaces)
    .bind(states)
    .fetch_all(db)
    .await?;
    Ok(count(rows, words.len()))
}

fn count(rows: Vec<(Option<String>, Vec<i64>, i64)>, words: usize) -> Hits {
    let mut hits = Hits {
        size: 0,
        with: vec![0; words],
        by_code: BTreeMap::new(),
    };
    for (code, found, size) in rows {
        let Some(code) = code else {
            hits.size = size as usize;
            continue;
        };
        let found: Vec<usize> = found.into_iter().map(|n| n as usize - 1).collect();
        for word in &found {
            hits.with[*word] += 1;
        }
        hits.by_code.insert(code, found);
    }
    hits
}

/// Like `hits`, for the memories that count in this place, and with the search words that agents saved. They
/// count as much as the answer.
pub(super) async fn hits_here(db: &mut PgConnection, here: &Here, words: &[Word]) -> Result<Hits> {
    let codes: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT i.code FROM items i WHERE {}",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .fetch_all(&mut *db)
    .await?;
    hits_in(
        db,
        &codes.iter().map(String::as_str).collect::<Vec<_>>(),
        words,
    )
    .await
}

pub(super) async fn hits_in(db: &mut PgConnection, codes: &[&str], words: &[Word]) -> Result<Hits> {
    let (queries, asks): (Vec<String>, Vec<String>) = words
        .iter()
        .map(|word| (word.query(), word.query().replace(":A", "")))
        .unzip();
    let rows: Vec<(Option<String>, Vec<i64>, i64)> = sqlx::query_as(
        "WITH pool AS MATERIALIZED (SELECT i.code, i.words FROM items i WHERE i.code = ANY($1)),
              asked AS MATERIALIZED (SELECT o, q::tsquery AS q, a::tsquery AS a FROM unnest($2::text[], $3::text[]) WITH ORDINALITY x (q, a, o)),
              hit AS (SELECT p.code, a.o FROM pool p JOIN asked a ON p.words @@ a.q
                      UNION SELECT s.code, a.o FROM item_asks s JOIN pool p USING (code) JOIN asked a ON s.words @@ a.a)
         SELECT code, array_agg(o ORDER BY o), 0::bigint FROM hit GROUP BY code UNION ALL SELECT NULL, '{}', count(*) FROM pool",
    )
    .bind(codes)
    .bind(&queries)
    .bind(&asks)
    .fetch_all(db)
    .await?;
    Ok(count(rows, words.len()))
}

/// For each memory the best share of the word weight of one part, when at least two words are shared.
pub(super) async fn share(
    db: &mut PgConnection,
    here: &Here,
    parts: &[Vec<Word>],
) -> Result<BTreeMap<String, f64>> {
    let mut words: Vec<Word> = Vec::new();
    let numbers: Vec<Vec<usize>> = parts
        .iter()
        .map(|part| {
            let number = |word: &Word| {
                words
                    .iter()
                    .position(|known| known == word)
                    .unwrap_or_else(|| {
                        words.push(word.clone());
                        words.len() - 1
                    })
            };
            part.iter().map(number).collect()
        })
        .collect();
    let hits = hits_here(db, here, &words).await?;
    let weight = |word: usize| hits.weight(word);
    let mut best = BTreeMap::new();
    for (code, held) in &hits.by_code {
        for part in &numbers {
            let shared: Vec<usize> = part
                .iter()
                .copied()
                .filter(|word| held.contains(word))
                .collect();
            if shared.len() < cairn_core::v2::budget::SHARED_WORDS {
                continue;
            }
            let share = shared.into_iter().map(weight).sum::<f64>()
                / part.iter().copied().map(weight).sum::<f64>();
            let known = best.entry(code.clone()).or_insert(0.0);
            *known = share.max(*known);
        }
    }
    Ok(best)
}

/// Memories whose topic the text names, with every word of the topic. Only for a topic whose words few
/// memories hold: a message about it is then about them, and else it says too little.
pub(super) async fn named(
    db: &mut PgConnection,
    here: &Here,
    words: &[Word],
) -> Result<Vec<String>> {
    let stems: Vec<&str> = words.iter().map(|word| word.english.as_str()).collect();
    Ok(sqlx::query_scalar(&format!(
        "WITH pool AS MATERIALIZED (SELECT i.code, lower(i.topic) AS topic, i.words FROM items i WHERE {}),
              topics AS MATERIALIZED (SELECT topic, plainto_tsquery('english', topic) AS words FROM pool WHERE topic NOT IN ('', 'other')
                GROUP BY topic HAVING numnode(plainto_tsquery('english', topic)) > 0
                   AND tsvector_to_array(to_tsvector('english', topic)) <@ $3::text[]),
              rare AS (SELECT t.topic FROM topics t JOIN pool p ON p.words @@ t.words GROUP BY t.topic HAVING count(*) <= $4)
         SELECT code FROM pool JOIN rare USING (topic)",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(&stems)
    .bind(cairn_core::v2::budget::TOPIC_HOLDS as i64)
    .fetch_all(db)
    .await?)
}

/// Joins ranked lists: a memory that stands high in two of them comes before one that stands high in only one.
pub(super) fn join(lists: &[Vec<String>]) -> BTreeMap<String, f64> {
    const SMOOTH: f64 = 60.0;
    let mut points = BTreeMap::new();
    for list in lists {
        for (rank, code) in list.iter().enumerate() {
            *points.entry(code.clone()).or_insert(0.0) += 1.0 / (SMOOTH + rank as f64 + 1.0);
        }
    }
    points
}
