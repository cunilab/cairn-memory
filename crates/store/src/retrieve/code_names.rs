use super::{LEXICAL_MATCH_CAP, Narrow, Store, search_matches, searchable};
use crate::Result;

// The expression and collation both have to match memories_code_names_idx.
const NAMES: &str = "(cairn_code_names(m.title || ' ' || m.summary || ' ' || m.reason || ' ' || m.detail, m.fields) COLLATE \"C\")";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Matching all the words of a joined name reads the whole text of each match, so fewer are read
/// than for the other lookups. The text search still finds the rest.
const WORD_MATCH_CAP: i64 = 256;

struct CodeQuery {
    text: String,
    exact: bool,
    expand: bool,
}

impl CodeQuery {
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
        // A hyphenated word is not a code name, but it may be one cut another way, so it asks
        // only for the name without its word breaks.
        if let [word] = words.as_slice() {
            if word.len() >= 5
                && word.contains('-')
                && !word.starts_with('-')
                && !word.ends_with('-')
                && word.bytes().any(|b| b.is_ascii_alphabetic())
                && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Some(Self {
                    text: (*word).to_owned(),
                    exact: false,
                    expand: false,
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
                   END AS parts,
                   -- One word without a dot or a path also asks for names cut another way.
                   CASE WHEN strpos({text}, '.') = 0 AND strpos({text}, '/') = 0
                             AND strpos({text}, ' ') = 0
                             AND length(translate({text}, '_-', '')) >= 4
                        THEN 'flat:' || translate(lower({text} COLLATE \"C\"), '_-', '')
                   END AS flat),
         pieces AS MATERIALIZED (
            -- A one-letter or empty piece, as in `__init__` or `OAuthClient`, is not indexed.
            SELECT exact, flat,
                   ARRAY(SELECT piece FROM unnest(input.parts) AS piece
                          WHERE length(piece) >= 2) AS parts
              FROM input),
         single AS MATERIALIZED (
            SELECT exact, flat, parts,
                   ARRAY(SELECT DISTINCT piece COLLATE \"C\"
                           FROM unnest(pieces.parts[1:16]) AS asked(piece)) AS different
              FROM pieces),
         q AS MATERIALIZED (
            -- One piece is looked up alone. More are looked up two by two, each pair on one name.
            SELECT exact, flat, parts,
                   CASE WHEN cardinality(different) = 1 THEN ARRAY['part:' || different[1]]
                        ELSE ARRAY(SELECT 'pair:' || one || ' ' || two
                                     FROM unnest(different) AS one, unnest(different) AS two
                                    WHERE one < two)
                   END AS keys,
                   CASE WHEN {exact} AND strpos({text}, '.') = 0 AND cardinality(parts) > 1
                        THEN plainto_tsquery('english', array_to_string(parts, ' '))
                   END AS words FROM single)"
    )
}

/// The same name cut another way counts like a match by pieces.
fn flat_match() -> String {
    format!("(q.flat IS NOT NULL AND {NAMES} @> ARRAY[q.flat])")
}

fn parts_match() -> String {
    format!("(cardinality(q.keys) > 0 AND {NAMES} @> q.keys)")
}

/// The console's `Related` search for a code name: the tables it reads first and the rows they
/// match. `original` holds what the search matched before, `named` the exact names.
pub(crate) struct ConsoleCodeSql {
    pub input: String,
    pub matches: String,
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
        let parts = parts_match();
        let flat = flat_match();
        let all_words = search_matches("q.words");
        let original = search_matches("websearch_to_tsquery('english', $7)");
        // Each lookup runs once through its own index. One condition with all of them would
        // recompute the names of every memory.
        let input = format!(
            "{input}, original AS MATERIALIZED (
                SELECT m.memory_id FROM memories m WHERE {original}),
             named AS MATERIALIZED (
                SELECT m.memory_id FROM memories m, q
                 WHERE q.exact IS NOT NULL AND {NAMES} @> ARRAY[q.exact]),
             matched AS MATERIALIZED (
                SELECT memory_id FROM original
                UNION SELECT memory_id FROM named
                UNION SELECT m.memory_id FROM memories m, q
                       WHERE numnode(q.words) = 2 * cardinality(q.parts) - 1 AND {all_words}
                UNION SELECT m.memory_id FROM memories m, q WHERE {parts}
                UNION SELECT m.memory_id FROM memories m, q WHERE {flat})"
        );
        Some(Self {
            input,
            matches: "m.memory_id IN (SELECT memory_id FROM matched)".to_owned(),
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
        let flat = flat_match();
        let sql = format!(
            "{input}, exact_hits AS (
                SELECT m.memory_id, m.created_at, 3::int4 AS tier FROM memories m, q
                 WHERE q.exact IS NOT NULL AND {NAMES} @> ARRAY[q.exact] AND {scope}{narrowed}
                 LIMIT {LEXICAL_MATCH_CAP}),
             parts_hits AS (
                SELECT m.memory_id, m.created_at, 1::int4 AS tier FROM memories m, q
                 WHERE {parts} AND {scope}{narrowed}
                 LIMIT {LEXICAL_MATCH_CAP}),
             flat_hits AS (
                SELECT m.memory_id, m.created_at, 1::int4 AS tier FROM memories m, q
                 WHERE {flat} AND {scope}{narrowed}
                 LIMIT {LEXICAL_MATCH_CAP}),
             word_hits AS (
                SELECT m.memory_id, m.created_at, 2::int4 AS tier FROM memories m, q
                 WHERE numnode(q.words) = 2 * cardinality(q.parts) - 1
                   AND {all_words} AND {scope}{narrowed}
                 LIMIT {WORD_MATCH_CAP})
             SELECT memory_id, max(tier) FROM (
                 SELECT * FROM exact_hits UNION ALL SELECT * FROM parts_hits
                 UNION ALL SELECT * FROM word_hits UNION ALL SELECT * FROM flat_hits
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
