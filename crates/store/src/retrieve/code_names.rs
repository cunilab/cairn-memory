use super::{LEXICAL_MATCH_CAP, Narrow, Store, search_matches, searchable};
use crate::Result;

// The expression and collation both have to match memories_code_names_idx.
const NAMES: &str = "(cairn_code_names(m.title || ' ' || m.summary || ' ' || m.reason || ' ' || m.detail, m.fields) COLLATE \"C\")";
const DOCUMENT: &str = "m.title || ' ' || m.summary || ' ' || m.reason || ' ' || m.detail";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CodeMatch {
    Parts,
    AllWords,
    Exact,
}

impl CodeMatch {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Parts => "code name parts",
            Self::AllWords => "all code words",
            Self::Exact => "exact code name",
        }
    }
}

pub(super) struct CodeQuery {
    text: String,
    exact: bool,
    expand: bool,
}

impl CodeQuery {
    pub(super) fn is_exact(query: &str) -> bool {
        Self::parse(query).is_some_and(|query| query.exact)
    }

    fn parse(query: &str) -> Option<Self> {
        // Restrict the added search to short names and plain words. Quotes, negation,
        // versions, errors and websearch OR keep their existing parsing.
        let words: Vec<_> = query.split_whitespace().collect();
        if words.is_empty()
            || words.len() > 8
            || query.len() > 240
            || words.iter().any(|word| word.eq_ignore_ascii_case("or"))
        {
            return None;
        }
        if let [word] = words.as_slice() {
            let path = word.contains('/');
            let camel = word.as_bytes().windows(2).any(|pair| {
                (pair[0].is_ascii_lowercase() || pair[0].is_ascii_digit())
                    && pair[1].is_ascii_uppercase()
            }) || word.as_bytes().windows(3).any(|triple| {
                triple[0].is_ascii_uppercase()
                    && triple[1].is_ascii_uppercase()
                    && triple[2].is_ascii_lowercase()
            });
            let exact = path || word.contains(['_', '.']) || camel;
            // `docker-compose.yml` is a file name. `well-known` and `2.0.0-beta` are not.
            let extension = word.rsplit_once('.').is_some_and(|(_, suffix)| {
                suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                    && suffix.bytes().any(|b| b.is_ascii_alphabetic())
            });
            if exact {
                if !word.bytes().any(|b| b.is_ascii_alphabetic())
                    || !word.bytes().all(|b| {
                        b.is_ascii_alphanumeric()
                            || b"_./".contains(&b)
                            || ((path || extension) && b == b'-')
                    })
                    || word.starts_with('-')
                    || word.ends_with(['/', '.'])
                    || (!path
                        && word.rsplit_once('.').is_some_and(|(_, suffix)| {
                            suffix.bytes().all(|byte| byte.is_ascii_digit())
                        }))
                {
                    return None;
                }
                return Some(Self {
                    text: (*word).to_owned(),
                    exact: true,
                    expand: !path,
                });
            }
        }
        let min_len = if words.len() == 1 { 4 } else { 2 };
        words
            .iter()
            .all(|word| word.len() >= min_len && word.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| Self {
                text: words.join(" "),
                exact: false,
                expand: true,
            })
    }
}

fn query_ctes(text: &str, exact: &str, expand: &str) -> String {
    format!(
        "WITH input AS MATERIALIZED (
            SELECT CASE WHEN {exact} THEN 'name:' || lower({text} COLLATE \"C\") END AS exact,
                   CASE WHEN NOT {expand} THEN '{{}}'::text[]
                        WHEN NOT {exact} THEN regexp_split_to_array(lower({text} COLLATE \"C\"), '\\s+')
                        WHEN strpos({text}, '.') <> 0 THEN ARRAY[lower({text} COLLATE \"C\")]
                        ELSE (SELECT parts FROM cairn_code_tokens({text}, '{{}}') LIMIT 1)
                   END AS parts),
         pieces AS MATERIALIZED (
            -- A one-letter or empty piece, as in `__init__` or `OAuthClient`, is not indexed.
            SELECT exact,
                   ARRAY(SELECT piece FROM unnest(input.parts) AS piece
                          WHERE length(piece) >= 2) AS parts
              FROM input),
         q AS MATERIALIZED (
            SELECT exact, parts,
                   ARRAY(SELECT 'part:' || unnest(parts)) AS keys,
                   CASE WHEN {exact} AND strpos({text}, '.') = 0 AND cardinality(parts) > 1
                        THEN plainto_tsquery('english', array_to_string(parts, ' '))
                   END AS words FROM pieces)"
    )
}

fn parts_match() -> String {
    format!(
        "(cardinality(q.keys) > 0 AND {NAMES} @> q.keys
          AND EXISTS (
              SELECT 1 FROM cairn_code_tokens({DOCUMENT}, m.fields) AS token
              WHERE token.parts @> q.parts
          ))"
    )
}

pub(crate) struct ConsoleCodeSql {
    pub input: String,
    pub matches: String,
    pub order: String,
}

impl ConsoleCodeSql {
    pub(crate) fn for_related(query: &str) -> Option<Self> {
        if cairn_core::retrieve::language::is_indonesian(query) {
            return None;
        }
        let query = CodeQuery::parse(query)?;
        let input = query_ctes(
            "$7",
            if query.exact { "TRUE" } else { "FALSE" },
            if query.expand { "TRUE" } else { "FALSE" },
        );
        let exact = format!("q.exact IS NOT NULL AND {NAMES} @> ARRAY[q.exact]");
        let parts = parts_match();
        let all_words = search_matches("q.words");
        let original = search_matches("websearch_to_tsquery('english', $7)");
        let terms = format!("(numnode(q.words) = 2 * cardinality(q.parts) - 1 AND {all_words})");
        Some(Self {
            input,
            matches: format!("(({exact}) OR {original} OR {terms} OR {parts})"),
            order: format!(
                "CASE WHEN {exact} THEN 3 WHEN {original} OR {terms} THEN 2 ELSE 1 END DESC"
            ),
        })
    }
}

impl Store {
    pub(super) async fn code_name_candidates(
        &self,
        person: &str,
        projects: &[String],
        narrow: &Narrow,
        query: &str,
    ) -> Result<Vec<(String, CodeMatch)>> {
        let Some(query) = CodeQuery::parse(query) else {
            return Ok(Vec::new());
        };
        let scope = searchable("m", "$1", "$2");
        let narrowed = narrow.sql("m", "$1", 6);
        let input = query_ctes("$3", "$4", "$5");
        let all_words = search_matches("q.words");
        let parts = parts_match();
        let sql = format!(
            "{input}, exact_hits AS (
                SELECT m.memory_id, m.created_at, 3::int4 AS tier FROM memories m, q
                 WHERE q.exact IS NOT NULL AND {NAMES} @> ARRAY[q.exact] AND {scope}{narrowed}
                 LIMIT {LEXICAL_MATCH_CAP}),
             parts_hits AS (
                SELECT m.memory_id, m.created_at, 1::int4 AS tier FROM memories m, q
                 WHERE {parts} AND {scope}{narrowed}
                 LIMIT {LEXICAL_MATCH_CAP}),
             word_hits AS (
                SELECT m.memory_id, m.created_at, 2::int4 AS tier FROM memories m, q
                 WHERE numnode(q.words) = 2 * cardinality(q.parts) - 1
                   AND {all_words} AND {scope}{narrowed}
                 LIMIT {LEXICAL_MATCH_CAP})
             SELECT memory_id, max(tier) FROM (
                 SELECT * FROM exact_hits UNION ALL SELECT * FROM parts_hits
                 UNION ALL SELECT * FROM word_hits
             ) AS hits GROUP BY memory_id
             ORDER BY max(tier) DESC, max(created_at) DESC, memory_id LIMIT 64"
        );
        let rows = narrow
            .bind(
                sqlx::query(&sql)
                    .bind(person)
                    .bind(projects)
                    .bind(query.text)
                    .bind(query.exact)
                    .bind(query.expand),
            )
            .try_map(|row: sqlx::postgres::PgRow| {
                use sqlx::Row;
                let tier = match row.try_get::<i32, _>(1)? {
                    3 => CodeMatch::Exact,
                    2 => CodeMatch::AllWords,
                    _ => CodeMatch::Parts,
                };
                Ok((row.try_get(0)?, tier))
            })
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }
}
