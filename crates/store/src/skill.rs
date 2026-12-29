use crate::memory::visible;
use crate::text_review::{
    Draft, TextParts, Writer, check_ids, close_text_fixes, insert_note, skill_target,
    store_suggestion,
};
use crate::{Result, Store, StoreError};
use cairn_core::capture::redact_sensitive_content;
use cairn_core::id::new_id;
use cairn_core::retrieve::prompt::PROMPT_QUERY_MAX_BYTES;
use cairn_core::skill::{
    BODY_MAX, DESCRIPTION_MAX, LIST_MAX_LIMIT, MAX_LIMIT, NAME_MAX, NOTE_MAX, TITLE_MAX,
};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

const SEARCH_VECTOR: &str = "setweight(to_tsvector('english', v.title), 'A') ||
    setweight(to_tsvector('english', v.description), 'B') ||
    setweight(to_tsvector('english', v.body), 'D')";
const VOTE_COUNTS: &str = "CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE vote = 'helpful') AS helpful,
           count(*) FILTER (WHERE vote = 'wrong') AS wrong
      FROM skill_votes sv WHERE sv.skill_id = v.skill_id AND sv.version = v.version
) votes";
const VERSION_COLUMNS: &str = "v.version, v.author_id, v.change_note,
    extract(epoch FROM v.created_at)::bigint AS created_at";
const ARCHIVE_COLUMNS: &str =
    "extract(epoch FROM s.archived_at)::bigint AS archived_at, s.archived_by";

#[derive(Deserialize)]
pub struct SkillDraft {
    pub name: String,
    /// An agent may leave title and description empty to keep the current ones.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub body: String,
    pub change_note: String,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct SkillCard {
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub version: i32,
    pub score: f32,
    pub votes: SkillVotes,
    /// Set for the console list only: suggestions waiting for a person.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub open_suggestions: Option<i64>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct SkillSearchResults {
    pub results: Vec<SkillCard>,
    pub next_offset: Option<u32>,
    /// Every skill the query and archive filter match, whatever `limit` and `offset` are.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total: i64,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct SkillVotes {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub helpful: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub wrong: i64,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct SkillVersion {
    pub version: i32,
    pub author_id: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    pub change_note: String,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct SkillDetail {
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub card: SkillCard,
    pub body: String,
    pub author_id: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    pub change_note: String,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub archived_at: Option<i64>,
    pub archived_by: Option<String>,
    pub my_vote: Option<String>,
    pub my_note: Option<String>,
    /// Set for the console only: whether this account may publish a new version.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub can_edit: Option<bool>,
    /// The procedure this skill was created from, when the reader can see that memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub source: Option<SkillSource>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, Serialize)]
pub struct SkillSource {
    pub memory_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillVote {
    Helpful,
    Wrong,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct SkillSuggestion {
    pub memory_id: String,
    pub title: String,
    pub description: String,
}

fn card(row: &PgRow) -> Result<SkillCard> {
    Ok(SkillCard {
        id: row.try_get("skill_id")?,
        name: row.try_get("name")?,
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        version: row.try_get("version")?,
        score: row.try_get("score")?,
        votes: SkillVotes {
            helpful: row.try_get("helpful")?,
            wrong: row.try_get("wrong")?,
        },
        open_suggestions: None,
    })
}

pub(crate) fn single_line(field: &str, raw: &str, max: usize) -> Result<String> {
    text(field, raw, max, false)
}

fn text(field: &str, raw: &str, max: usize, multiline: bool) -> Result<String> {
    let value = if multiline { raw } else { raw.trim() };
    if value.trim().is_empty() {
        return Err(StoreError::Validation(format!("{field} is required")));
    }
    if value.len() > max {
        return Err(StoreError::Validation(format!(
            "{field} is {} bytes; the limit is {max}",
            value.len()
        )));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(StoreError::Validation(format!(
            "{field} contains control characters"
        )));
    }
    let redacted = redact_sensitive_content(value);
    if redacted.len() > max {
        return Err(StoreError::Validation(format!(
            "{field} is {} bytes after redaction; the limit is {max}",
            redacted.len()
        )));
    }
    Ok(redacted)
}

fn unchanged_since(shown: Option<i32>, current: i32) -> Result<()> {
    match shown {
        Some(shown) if shown != current => Err(StoreError::TextChanged(format!(
            "this skill changed meanwhile: version {current} is current, not {shown}. Nothing was saved."
        ))),
        _ => Ok(()),
    }
}

fn valid_name(name: &str) -> Result<()> {
    if name.len() > NAME_MAX
        || !name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
        || redact_sensitive_content(name) != name
    {
        return Err(StoreError::Validation(format!(
            "name must be 1 to {NAME_MAX} bytes of lowercase letters or digits separated by single hyphens; this one is {} bytes",
            name.len()
        )));
    }
    Ok(())
}

impl SkillDraft {
    fn validated(self) -> Result<Self> {
        valid_name(&self.name)?;
        Ok(Self {
            name: self.name,
            title: text("title", &self.title, TITLE_MAX, false)?,
            description: text("description", &self.description, DESCRIPTION_MAX, false)?,
            body: text("body", &self.body, BODY_MAX, true)?,
            change_note: text("change note", &self.change_note, NOTE_MAX, false)?,
        })
    }
}

pub(crate) async fn insert_version(
    db: &mut PgConnection,
    id: &str,
    version: i32,
    person: &str,
    draft: SkillDraft,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO skill_versions (skill_id, version, title, description, body, change_note, author_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(version)
    .bind(draft.title)
    .bind(draft.description)
    .bind(draft.body)
    .bind(draft.change_note)
    .bind(person)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn lock_skill(
    db: &mut PgConnection,
    key: &str,
) -> Result<(String, String, i32, bool)> {
    sqlx::query_as(
        "SELECT skill_id, name, current_version, archived_at IS NOT NULL FROM skills
          WHERE skill_id = $1 OR name = $1 FOR UPDATE",
    )
    .bind(key)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| StoreError::NotFound("skill".into()))
}

pub(crate) const CHANGE_REFUSED: &str = "only a server admin or whoever created this skill can change it or decide on its suggestions; your agent can send a suggestion instead";

/// Whether the person may publish a version of this skill: a server admin, or the account that
/// created it, the author of its first version. A creator who is gone or disabled leaves the
/// admins.
pub(crate) async fn may_change(db: &mut PgConnection, person: &str, id: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM accounts a
          WHERE a.person_id = $2 AND a.status = 'active'
            AND (a.is_admin OR a.person_id =
                 (SELECT author_id FROM skill_versions WHERE skill_id = $1 AND version = 1)))",
    )
    .bind(id)
    .bind(person)
    .fetch_one(db)
    .await?)
}

/// Asked in the transaction of the write, after it locked the skill.
pub(crate) async fn require_change(db: &mut PgConnection, person: &str, id: &str) -> Result<()> {
    if may_change(db, person, id).await? {
        return Ok(());
    }
    Err(StoreError::Forbidden(CHANGE_REFUSED.into()))
}

fn active(archived: bool) -> Result<()> {
    if archived {
        return Err(StoreError::Conflict("skill is archived".into()));
    }
    Ok(())
}

impl Store {
    pub async fn search_skills(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
        archived: bool,
    ) -> Result<SkillSearchResults> {
        if query.len() > PROMPT_QUERY_MAX_BYTES || query.contains('\0') {
            return Err(StoreError::Validation("invalid skill search query".into()));
        }
        let query = redact_sensitive_content(query.trim());
        let limit = limit.clamp(1, LIST_MAX_LIMIT);
        // Choose the result set before paging so an empty page never triggers the fallback.
        // A leading dash or standalone OR is syntax. Hyphens inside words are allowed.
        let rows = sqlx::query(&format!(
            r#"WITH q AS (SELECT websearch_to_tsquery('english', $1) AS terms),
             strict AS (
               SELECT v.skill_id, s.name, v.version, 0::bigint AS matched_words,
                      CASE WHEN s.name = lower($1) THEN 1::float4
                           ELSE ts_rank_cd(({SEARCH_VECTOR}), q.terms, 32) END AS score
               FROM skills s JOIN skill_versions v ON (v.skill_id, v.version) = (s.skill_id, s.current_version)
               CROSS JOIN q
              WHERE (s.archived_at IS NOT NULL) = $4
                AND ($1 = '' OR s.name = lower($1) OR ({SEARCH_VECTOR}) @@ q.terms)
             ), fallback_words AS MATERIALIZED (
               SELECT tsvector_to_array(to_tsvector('english', $1)) AS words
                WHERE NOT EXISTS (SELECT 1 FROM strict)
                  AND $1 !~* '["]|(^|[^[:alnum:]_])-|(^|[^[:alnum:]_-])or($|[^[:alnum:]_-])'
             ), fallback_query AS (
               SELECT words,
                      (SELECT string_agg(array_to_tsvector(ARRAY[word])::text, ' | ')::tsquery
                         FROM unnest(words) AS word) AS any_word
                 FROM fallback_words WHERE cardinality(words) > 0
             ), matches AS (
               SELECT * FROM strict
               UNION ALL
               SELECT v.skill_id, s.name, v.version, coverage.matched_words,
                      ts_rank_cd(({SEARCH_VECTOR}), f.any_word, 32) AS score
                 FROM fallback_query f
                 JOIN skills s ON (s.archived_at IS NOT NULL) = $4
                 JOIN skill_versions v ON (v.skill_id, v.version) = (s.skill_id, s.current_version)
                 CROSS JOIN LATERAL (
                   SELECT count(*) AS matched_words
                     FROM unnest(({SEARCH_VECTOR})) AS term
                    WHERE term.lexeme = ANY(f.words)
                 ) coverage
                WHERE ({SEARCH_VECTOR}) @@ f.any_word
                  AND coverage.matched_words * 2 >= cardinality(f.words)
             ), totals AS (SELECT count(*) AS total FROM matches)
             SELECT totals.total, page.*, v.title, v.description, votes.*
               FROM totals
               LEFT JOIN (
                 SELECT * FROM matches
                  ORDER BY matched_words DESC, score DESC, name LIMIT $2 OFFSET $3
               ) page ON true
               LEFT JOIN skill_versions v ON (v.skill_id, v.version) = (page.skill_id, page.version)
               {VOTE_COUNTS}
              ORDER BY page.matched_words DESC, page.score DESC, page.name"#
        ))
        .bind(&query)
        .bind(i64::from(limit))
        .bind(i64::from(offset))
        .bind(archived)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = rows[0].try_get("total")?;
        let next_offset = offset
            .checked_add(limit)
            .filter(|&next| i64::from(next) < total);
        Ok(SkillSearchResults {
            results: if total > i64::from(offset) {
                rows.iter().map(card).collect::<Result<_>>()?
            } else {
                Vec::new()
            },
            next_offset,
            total,
        })
    }

    pub async fn get_skill(
        &self,
        person: &str,
        key: &str,
        version: Option<i32>,
        allow_archived: bool,
    ) -> Result<SkillDetail> {
        let row = sqlx::query(&format!(
            "SELECT v.skill_id, s.name, v.title, v.description, v.body, votes.*, 0::float4 AS score,
                    {VERSION_COLUMNS}, {ARCHIVE_COLUMNS}, mine.vote, mine.note,
                    s.current_version, s.source_memory_id
               FROM skills s JOIN skill_versions v ON v.skill_id = s.skill_id
               {VOTE_COUNTS}
               LEFT JOIN skill_votes mine ON (mine.skill_id, mine.version, mine.person_id) = (v.skill_id, v.version, $3)
              WHERE (s.skill_id = $1 OR s.name = $1) AND v.version = coalesce($2, s.current_version)"
        ))
        .bind(key)
        .bind(version)
        .bind(person)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("skill version".into()))?;
        let archived_at: Option<i64> = row.try_get("archived_at")?;
        active(archived_at.is_some() && !allow_archived)?;
        let current: i32 = row.try_get("current_version")?;
        let version: i32 = row.try_get("version")?;
        let source_id: Option<String> = row.try_get("source_memory_id")?;
        let source = if version == current {
            // Only the console opens an archived skill; an agent does not see a source kept away.
            self.skill_source(person, source_id.as_deref(), !allow_archived)
                .await?
        } else {
            None
        };
        Ok(SkillDetail {
            card: card(&row)?,
            body: row.try_get("body")?,
            author_id: row.try_get("author_id")?,
            created_at: row.try_get("created_at")?,
            change_note: row.try_get("change_note")?,
            archived_at,
            archived_by: row.try_get("archived_by")?,
            my_vote: row.try_get("vote")?,
            my_note: row.try_get("note")?,
            can_edit: None,
            source,
        })
    }

    /// Title and project of the source memory, or nothing when the reader cannot see it.
    async fn skill_source(
        &self,
        person: &str,
        memory_id: Option<&str>,
        agent: bool,
    ) -> Result<Option<SkillSource>> {
        let Some(memory_id) = memory_id else {
            return Ok(None);
        };
        let scope = if agent {
            crate::memory::agent_visible("m", "$1")
        } else {
            crate::memory::visible("m", "$1")
        };
        let row = sqlx::query(&format!(
            "SELECT m.title, m.project_id, p.name AS project_name
               FROM memories m
               LEFT JOIN projects p ON p.project_id = m.project_id
              WHERE m.memory_id = $2 AND {scope}"
        ))
        .bind(person)
        .bind(memory_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Option<String> = row.try_get("project_id")?;
        let project_name: Option<String> = row.try_get("project_name")?;
        Ok(Some(SkillSource {
            memory_id: memory_id.to_owned(),
            title: row.try_get("title")?,
            project_id,
            project_name,
        }))
    }

    pub async fn skill_versions(&self, key: &str) -> Result<Vec<SkillVersion>> {
        let rows = sqlx::query(&format!(
            "SELECT {VERSION_COLUMNS} FROM skills s JOIN skill_versions v USING (skill_id)
              WHERE s.skill_id = $1 OR s.name = $1 ORDER BY v.version DESC"
        ))
        .bind(key)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(SkillVersion {
                    version: row.try_get("version")?,
                    author_id: row.try_get("author_id")?,
                    created_at: row.try_get("created_at")?,
                    change_note: row.try_get("change_note")?,
                })
            })
            .collect()
    }

    /// What a console needs to show its buttons; every write asks again for itself.
    pub async fn may_change_skill(&self, person: &str, id: &str) -> Result<bool> {
        may_change(&mut *self.pool.acquire().await?, person, id).await
    }

    pub async fn save_skill(
        &self,
        person: &str,
        draft: SkillDraft,
        create_only: bool,
    ) -> Result<SkillDetail> {
        self.publish_skill(person, draft, create_only, None).await
    }

    /// A save from the console, which names the version its page showed. Refused once another
    /// version is current.
    pub async fn save_skill_from_console(
        &self,
        person: &str,
        draft: SkillDraft,
        shown: Option<i32>,
    ) -> Result<SkillDetail> {
        self.publish_skill(person, draft, false, shown).await
    }

    async fn publish_skill(
        &self,
        person: &str,
        draft: SkillDraft,
        create_only: bool,
        shown: Option<i32>,
    ) -> Result<SkillDetail> {
        let draft = draft.validated()?;
        let mut tx = self.pool.begin().await?;
        let created: Option<String> = sqlx::query_scalar(
            "INSERT INTO skills (skill_id, name) VALUES ($1, $2)
             ON CONFLICT (name) DO NOTHING RETURNING skill_id",
        )
        .bind(new_id("skill"))
        .bind(&draft.name)
        .fetch_optional(&mut *tx)
        .await?;
        let (id, version) = match created {
            Some(id) => (id, 1),
            None if create_only => {
                return Err(StoreError::Conflict("skill name is already in use".into()));
            }
            None => {
                let (id, _, version, archived) = lock_skill(&mut tx, &draft.name).await?;
                active(archived)?;
                require_change(&mut tx, person, &id).await?;
                unchanged_since(shown, version)?;
                (id, version + 1)
            }
        };
        insert_version(&mut tx, &id, version, person, draft).await?;
        set_current(&mut tx, &id, version).await?;
        close_text_fixes(&mut tx, &id, None, "resolved").await?;
        tx.commit().await?;
        self.get_skill(person, &id, Some(version), true).await
    }

    /// An agent's save. A new name becomes a skill at once. For an existing one the text is kept
    /// as a suggestion and the current version stays; `base` is the version the agent read, which
    /// a client that names its session must send. Returns the current skill and whether this was a
    /// suggestion.
    pub async fn save_skill_from_agent(
        &self,
        writer: &Writer<'_>,
        mut draft: SkillDraft,
        base: Option<i32>,
    ) -> Result<(SkillDetail, bool)> {
        let person = writer.person_id;
        check_ids(writer)?;
        valid_name(&draft.name)?;
        let mut tx = self.pool.begin().await?;
        let created: Option<String> = sqlx::query_scalar(
            "INSERT INTO skills (skill_id, name) VALUES ($1, $2)
             ON CONFLICT (name) DO NOTHING RETURNING skill_id",
        )
        .bind(new_id("skill"))
        .bind(&draft.name)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = created {
            insert_version(&mut tx, &id, 1, person, draft.validated()?).await?;
            tx.commit().await?;
            return Ok((self.get_skill(person, &id, Some(1), false).await?, false));
        }
        let (id, _, current, archived) = lock_skill(&mut tx, &draft.name).await?;
        active(archived)?;
        // A client before 0.1.25 names no session and cannot send a version either.
        if base.map_or(writer.session_id.is_some(), |base| base != current) {
            return Err(StoreError::TextChanged(format!(
                "version {current} is current. Read it with skill_get, apply your change, send version {current}"
            )));
        }
        let target = skill_target(&mut tx, &id).await?;
        let now = target.current.clone();
        if draft.title.trim().is_empty() {
            draft.title = now.title.clone().unwrap_or_default();
        }
        if draft.description.trim().is_empty() {
            draft.description = now.description.clone().unwrap_or_default();
        }
        let draft = draft.validated()?;
        let parts = TextParts {
            title: Some(draft.title),
            description: Some(draft.description),
            body: draft.body,
        };
        if parts == now {
            return Err(StoreError::Validation(
                "that is already the current text".into(),
            ));
        }
        let suggestion = Draft {
            title: parts.title.as_deref(),
            description: parts.description.as_deref(),
            body: &parts.body,
            change_note: &draft.change_note,
            base_known: base.is_some(),
        };
        store_suggestion(&mut tx, &target, writer, suggestion).await?;
        tx.commit().await?;
        Ok((
            self.get_skill(person, &id, Some(current), false).await?,
            true,
        ))
    }

    /// Adds the number of open suggestions to each card of the console list.
    pub async fn mark_open_suggestions(&self, cards: &mut [SkillCard]) -> Result<()> {
        let ids: Vec<&str> = cards.iter().map(|card| card.id.as_str()).collect();
        let counts: Vec<(String, i64)> = sqlx::query_as(
            "SELECT target, count(*) FROM text_suggestions
              WHERE status = 'open' AND target = ANY($1) GROUP BY target",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        for card in cards {
            card.open_suggestions = counts
                .iter()
                .find(|(target, _)| *target == card.id)
                .map(|(_, count)| *count);
        }
        Ok(())
    }

    pub async fn roll_back_skill(
        &self,
        person: &str,
        key: &str,
        version: i32,
        change_note: &str,
        shown: Option<i32>,
    ) -> Result<SkillDetail> {
        let change_note = text("change note", change_note, NOTE_MAX, false)?;
        let mut tx = self.pool.begin().await?;
        let (id, _, latest, archived) = lock_skill(&mut tx, key).await?;
        active(archived)?;
        require_change(&mut tx, person, &id).await?;
        unchanged_since(shown, latest)?;
        let next = latest + 1;
        let inserted = sqlx::query(
            "INSERT INTO skill_versions (skill_id, version, title, description, body, change_note, author_id)
             SELECT skill_id, $2, title, description, body, $3, $4 FROM skill_versions
              WHERE skill_id = $1 AND version = $5",
        )
        .bind(&id).bind(next).bind(change_note).bind(person).bind(version)
        .execute(&mut *tx).await?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::NotFound("skill version".into()));
        }
        set_current(&mut tx, &id, next).await?;
        close_text_fixes(&mut tx, &id, None, "resolved").await?;
        tx.commit().await?;
        self.get_skill(person, &id, Some(next), true).await
    }

    /// One vote per person and version, and every note kept as its own row. No `version` means
    /// the current one.
    pub async fn vote_for_skill(
        &self,
        writer: &Writer<'_>,
        key: &str,
        version: Option<i32>,
        vote: SkillVote,
        note: Option<&str>,
    ) -> Result<SkillDetail> {
        let person = writer.person_id;
        let note = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| text("vote note", s, NOTE_MAX, false))
            .transpose()?;
        check_ids(writer)?;
        let vote = match vote {
            SkillVote::Helpful => "helpful",
            SkillVote::Wrong => "wrong",
        };
        let mut tx = self.pool.begin().await?;
        let (id, _, current, archived) = lock_skill(&mut tx, key).await?;
        active(archived)?;
        let version = version.unwrap_or(current);
        let saved = sqlx::query(
            "INSERT INTO skill_votes (skill_id, version, person_id, vote, note)
             SELECT skill_id, version, $3, $4, $5 FROM skill_versions WHERE skill_id = $1 AND version = $2
             ON CONFLICT (skill_id, version, person_id) DO UPDATE SET vote = EXCLUDED.vote, note = EXCLUDED.note",
        )
        .bind(&id).bind(version).bind(person).bind(vote).bind(&note)
        .execute(&mut *tx).await?;
        if saved.rows_affected() == 0 {
            return Err(StoreError::NotFound("skill version".into()));
        }
        if let Some(note) = &note {
            let target = skill_target(&mut tx, &id).await?;
            insert_note(&mut tx, &target, version, writer, vote, note).await?;
        }
        tx.commit().await?;
        self.get_skill(person, &id, Some(version), true).await
    }

    pub async fn set_skill_archive(&self, person: &str, key: &str, archive: bool) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let (id, name, _, archived) = lock_skill(&mut tx, key).await?;
        if archive != archived {
            sqlx::query(
                "UPDATE skills SET archived_at = CASE WHEN $3 THEN now() END,
                                   archived_by = CASE WHEN $3 THEN $2 END
                  WHERE skill_id = $1",
            )
            .bind(&id)
            .bind(person)
            .bind(archive)
            .execute(&mut *tx)
            .await?;
            crate::account::audit_tx(
                &mut tx,
                person,
                None,
                if archive {
                    "skill_archived"
                } else {
                    "skill_restored"
                },
                Some(&id),
                serde_json::json!({"name": name}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) async fn set_current(db: &mut PgConnection, id: &str, version: i32) -> Result<()> {
    sqlx::query("UPDATE skills SET current_version = $2 WHERE skill_id = $1")
        .bind(id)
        .bind(version)
        .execute(db)
        .await?;
    Ok(())
}

const SUGGEST_FETCHED: i32 = 5;
const SUGGEST_HELPFUL: i32 = 2;

fn suggested() -> String {
    format!(
        "m.kind = 'procedure' AND m.status = 'active' AND m.stale_cause IS NULL
          AND (u.fetched >= {SUGGEST_FETCHED} OR u.helpful >= {SUGGEST_HELPFUL})
          AND jsonb_path_exists(m.fields, '$.steps[*] ? (@ like_regex \"[^[:space:]]\")')
          AND NOT EXISTS (SELECT 1 FROM skill_suggestion_dismissals d
                           WHERE d.memory_id = m.memory_id AND d.person_id = $1)
          AND {}",
        visible("m", "$1")
    )
}

impl Store {
    pub async fn skill_suggestions(&self, person: &str) -> Result<Vec<SkillSuggestion>> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(&format!(
            "SELECT m.memory_id, m.title, m.summary FROM memories m JOIN usage u USING (memory_id)
              WHERE {} AND NOT EXISTS (SELECT 1 FROM skills s WHERE s.source_memory_id = m.memory_id)
              ORDER BY u.helpful DESC, u.fetched DESC, m.memory_id LIMIT {MAX_LIMIT}",
            suggested()
        ))
        .bind(person)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(memory_id, title, description)| SkillSuggestion {
                memory_id,
                title,
                description,
            })
            .collect())
    }

    pub async fn dismiss_skill_suggestion(&self, person: &str, memory_id: &str) -> Result<()> {
        sqlx::query(&format!(
            "INSERT INTO skill_suggestion_dismissals (person_id, memory_id)
             SELECT $1, m.memory_id FROM memories m JOIN usage u USING (memory_id)
              WHERE m.memory_id = $2 AND {} ON CONFLICT DO NOTHING",
            suggested()
        ))
        .bind(person)
        .bind(memory_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn convert_skill_suggestion(
        &self,
        person: &str,
        memory_id: &str,
    ) -> Result<SkillDetail> {
        let mut tx = self.pool.begin().await?;
        let (title, description, steps): (String, String, serde_json::Value) = sqlx::query_as(&format!(
            "SELECT m.title, m.summary, m.fields -> 'steps' FROM memories m JOIN usage u USING (memory_id)
              WHERE m.memory_id = $2 AND {} FOR UPDATE OF m",
            suggested()
        ))
        .bind(person)
        .bind(memory_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("skill suggestion".into()))?;
        if let Some(id) = sqlx::query_scalar::<_, String>(
            "SELECT skill_id FROM skills WHERE source_memory_id = $1",
        )
        .bind(memory_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            tx.commit().await?;
            return self.get_skill(person, &id, None, false).await;
        }
        let id = new_id("skill");
        let suffix = id.trim_start_matches("skill_");
        let slug = title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        let slug = slug[..slug.len().min(NAME_MAX)].trim_end_matches('-');
        let name = if slug.is_empty() { "skill" } else { slug };
        let body = steps
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .filter(|step| !step.trim().is_empty())
            .enumerate()
            .map(|(i, step)| format!("{}. {}", i + 1, step.trim()))
            .collect::<Vec<_>>()
            .join("\n");
        let mut draft = SkillDraft {
            name: name.to_owned(),
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
            description: description.split_whitespace().collect::<Vec<_>>().join(" "),
            body,
            change_note: "Created from a procedure memory".into(),
        };
        draft
            .title
            .truncate(draft.title.floor_char_boundary(TITLE_MAX));
        draft
            .description
            .truncate(draft.description.floor_char_boundary(DESCRIPTION_MAX));
        let mut draft = draft.validated()?;
        let inserted = sqlx::query(
            "INSERT INTO skills (skill_id, name, source_memory_id) VALUES ($1, $2, $3)
             ON CONFLICT (name) DO NOTHING",
        )
        .bind(&id)
        .bind(&draft.name)
        .bind(memory_id)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let prefix = name[..name.len().min(NAME_MAX - 1 - suffix.len())].trim_end_matches('-');
            draft.name = format!("{prefix}-{suffix}");
            sqlx::query(
                "INSERT INTO skills (skill_id, name, source_memory_id) VALUES ($1, $2, $3)",
            )
            .bind(&id)
            .bind(&draft.name)
            .bind(memory_id)
            .execute(&mut *tx)
            .await?;
        }
        insert_version(&mut tx, &id, 1, person, draft).await?;
        tx.commit().await?;
        self.get_skill(person, &id, Some(1), true).await
    }
}

/// Coverage uses the same unembedded lexical score as memory prompt recall.
pub(crate) async fn prompt_skill(
    db: &mut PgConnection,
    prompt: &str,
    min_score: f32,
) -> Result<Option<(String, String, String)>> {
    Ok(sqlx::query_as(
        "WITH q AS (
           SELECT tsvector_to_array(to_tsvector('english', $1)) AS lexemes,
                  replace(plainto_tsquery('english', $1)::text, ' & ', ' | ')::tsquery AS any_term
         )
         SELECT s.skill_id, v.title, v.description FROM skills s
           JOIN skill_versions v ON (v.skill_id, v.version) = (s.skill_id, s.current_version)
           CROSS JOIN q
           CROSS JOIN LATERAL (
             SELECT count(*)::float4 / nullif(cardinality(q.lexemes), 0)::float4 AS score
               FROM unnest(v.card_vector) t WHERE t.lexeme = ANY(q.lexemes)
           ) matched
          WHERE s.archived_at IS NULL AND v.card_vector @@ q.any_term AND matched.score >= $2
          ORDER BY matched.score DESC, s.name LIMIT 1 FOR SHARE OF s",
    )
    .bind(prompt)
    .bind(min_score)
    .fetch_optional(db)
    .await?)
}
