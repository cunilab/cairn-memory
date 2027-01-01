//! Shared words. PostgreSQL makes the word forms, in English and Indonesian. Which memories hold them is
//! counted among the ones this person may read, so a word that is rare for them weighs much.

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
    let mut hits = Hits {
        size: 0,
        with: vec![0; words.len()],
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
    Ok(hits)
}
