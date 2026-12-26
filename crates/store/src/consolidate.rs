use crate::link::insert_link;
use crate::memory::{MEMORY_SELECT_WITH_DETAIL, SaveSource, memory_from_row, visible};
use crate::{Result, Store};
use cairn_core::capture::WorkContext;
use cairn_core::memory::{Memory, Relation, SaveInput, Scope};
use cairn_core::process::consolidate::{
    Band, CANDIDATES, SUPERSEDE_AT, Side, band, duplicate_claim, guard, opposite_polarity,
};
use cairn_core::process::{NewMemory, Origin};
use sqlx::{PgConnection, Row};

/// What one consolidation changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Consolidated {
    /// Older memories now `superseded` by a newer one.
    pub superseded: Vec<String>,
    /// Memories that got an automatic `relates` link.
    pub related: Vec<String>,
    /// The global copy this memory's promotion created or joined, if any.
    pub promoted: Option<String>,
}

/// A twin in another project: a rule or gotcha this close in meaning counts as "the same lesson".
const PROMOTE_AT: f32 = SUPERSEDE_AT;
/// The owner of every promoted copy: no person wrote it.
pub(crate) const SYSTEM_OWNER: &str = "system";

/// Save coaching runs before the embedding job. Compare the same English lexemes as retrieval
/// and use consolidation's high threshold and guards for a suggestion to replace a memory.
pub(crate) async fn save_duplicate(
    tx: &mut PgConnection,
    person_id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
) -> Result<Option<(String, String)>> {
    save_duplicate_of(
        tx,
        person_id,
        project_id,
        &Probe {
            scope: new.scope,
            title: &new.title,
            summary: &new.summary,
            identity_hash: &new.identity_hash,
            excluded: new
                .supersedes
                .iter()
                .chain(&new.contradicts)
                .map(String::as_str)
                .collect(),
            chat_id_hash: new.chat_id_hash.as_ref().map(|hash| hash.as_str()),
            branch: new.context.branch.as_deref(),
        },
    )
    .await
}

/// What the duplicate check reads of a save, or of a stored note being checked again.
pub(crate) struct Probe<'a> {
    pub scope: Scope,
    pub title: &'a str,
    pub summary: &'a str,
    pub identity_hash: &'a str,
    pub excluded: Vec<&'a str>,
    pub chat_id_hash: Option<&'a str>,
    pub branch: Option<&'a str>,
}

pub(crate) const SAVE_DUPLICATE_MIN_LEXEMES: i32 = 5;

pub(crate) async fn save_duplicate_of(
    tx: &mut PgConnection,
    person_id: &str,
    project_id: Option<&str>,
    new: &Probe<'_>,
) -> Result<Option<(String, String)>> {
    let text = format!("{} {}", new.title, new.summary);
    let visible = visible("m", "$1");
    let matches = sqlx::query(&format!(
        "WITH input AS (
             SELECT tsvector_to_array(to_tsvector('english', $4)) AS words,
                    replace(plainto_tsquery('english', $4)::text, ' & ', ' | ')::tsquery AS terms
         ), matches AS (
             SELECT m.memory_id, m.repo_branch, m.title, m.summary,
                    n.shared::float4 / NULLIF(cardinality(input.words) + cardinality(other.words) - n.shared, 0) AS score
               FROM input CROSS JOIN memories m
               CROSS JOIN LATERAL (
                   SELECT tsvector_to_array(to_tsvector('english', m.title || ' ' || m.summary)) AS words
               ) other
               CROSS JOIN LATERAL (
                   SELECT count(*) AS shared FROM unnest(other.words) AS w WHERE w = ANY(input.words)
               ) n
              WHERE m.owner_id = $1 AND m.scope = $2 AND m.project_id IS NOT DISTINCT FROM $3
                AND m.status = 'active' AND m.stale_cause IS NULL AND {visible} AND m.kind <> 'handoff'
                AND m.chat_id_hash IS NOT DISTINCT FROM $9
                AND m.identity_hash <> $5 AND m.memory_id <> ALL($6)
                AND cardinality(input.words) >= $10 AND m.search_tsv @@ input.terms
         )
         SELECT memory_id, repo_branch, title, summary FROM matches
          WHERE score >= $7 ORDER BY score DESC, memory_id LIMIT $8"
    ))
    .bind(person_id)
    .bind(new.scope.as_str())
    .bind(project_id)
    .bind(&text)
    .bind(new.identity_hash)
    .bind(&new.excluded)
    .bind(SUPERSEDE_AT)
    .bind(CANDIDATES as i64)
    .bind(new.chat_id_hash)
    .bind(SAVE_DUPLICATE_MIN_LEXEMES)
    .fetch_all(tx)
    .await?;
    for row in matches {
        let title: String = row.try_get("title")?;
        let summary: String = row.try_get("summary")?;
        let branch: Option<String> = row.try_get("repo_branch")?;
        let newer = Side {
            branch: new.branch,
            origin: Origin::Agent,
        };
        // Owner and visibility were checked above. For an agent source the origin guard cannot fire.
        let older = Side {
            branch: branch.as_deref(),
            origin: Origin::Agent,
        };
        if guard(
            Band::Supersede,
            newer,
            older,
            &text,
            &format!("{title} {summary}"),
        ) == Band::Supersede
        {
            return Ok(Some((row.try_get("memory_id")?, title)));
        }
    }
    Ok(None)
}

pub(crate) async fn lock_cohort(tx: &mut PgConnection, memory_id: &str) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(concat_ws('|', current_schema(), owner_id, scope, coalesce(project_id, ''), kind), 0)) FROM memories WHERE memory_id=$1")
        .bind(memory_id).execute(tx).await?;
    Ok(())
}
/// A lock per kind so two twins promoted at once make one copy.
async fn lock_promotion(tx: &mut PgConnection, kind: &str) -> Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(current_schema() || '|promote|' || $1, 0))",
    )
    .bind(kind)
    .execute(tx)
    .await?;
    Ok(())
}

/// The reserved account that owns promoted copies. Created on first use; it cannot log in.
async fn ensure_system_owner(pool: &sqlx::PgPool) -> Result<()> {
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, status)
         VALUES ($1, 'system@cairn.invalid', '!', 'disabled') ON CONFLICT DO NOTHING",
    )
    .bind(SYSTEM_OWNER)
    .execute(pool)
    .await?;
    Ok(())
}

impl Store {
    /// The `consolidate` job body. Takes the 20 nearest neighbours with the same owner, scope,
    /// project and kind (the cohort is selected first, then ranked exactly). Cosine >= 0.75 adds
    /// an automatic `relates` link and does not supersede: save-time merge owns that cohort.
    /// A declared `contradicts` link between two memories is never overridden. Cross-project
    /// promotion is unchanged.
    pub async fn consolidate_memory(&self, memory_id: &str) -> Result<Consolidated> {
        let mut out = Consolidated::default();
        let mut tx = self.pool.begin().await?;
        // One consolidation per cohort at a time: two jobs on a mutual near-duplicate pair each
        // update the other's row and would deadlock.
        lock_cohort(&mut tx, memory_id).await?;
        crate::project::lock_memory_projects(&mut tx, &[memory_id]).await?;
        let subject = sqlx::query(
            "SELECT owner_id, scope, project_id, kind, status, repo_branch, origin, title, summary, chat_id_hash,
                    embedding::text AS embedding
               FROM memories WHERE memory_id = $1 AND embedding IS NOT NULL
                AND (origin <> 'agent' OR rank <> 'candidate') FOR UPDATE",
        )
        .bind(memory_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(subject) = subject else {
            return Ok(out);
        };
        let kind: String = subject.try_get("kind")?;
        let status: String = subject.try_get("status")?;
        if kind == "handoff" || status.as_str() != "active" {
            return Ok(out);
        }
        let vector: String = subject.try_get("embedding")?;
        let claim = format!(
            "{} {}",
            subject.try_get::<&str, _>("title")?,
            subject.try_get::<&str, _>("summary")?
        );
        // The cohort is materialised before the distance sort, so no hnsw scan can cut the
        // window to other people's nearest vectors first.
        let neighbours = sqlx::query(
            "WITH cohort AS MATERIALIZED (
                 SELECT m.memory_id, m.created_at, m.embedding, m.repo_branch, m.origin, m.title, m.summary
                   FROM memories m
                  WHERE m.embedding IS NOT NULL AND m.owner_id = $2 AND m.scope = $3 AND m.project_id IS NOT DISTINCT FROM $4 AND m.kind = $5
                    AND m.chat_id_hash IS NOT DISTINCT FROM $8
                    AND m.memory_id <> $6 AND m.status = 'active'
                    AND (m.origin <> 'agent' OR m.rank <> 'candidate'))
             SELECT c.memory_id, c.repo_branch, c.origin, c.title, c.summary,
                    1 - (c.embedding <=> $1::vector) AS cosine,
                    (c.created_at, c.memory_id) > (s.created_at, s.memory_id) AS neighbour_newer
               FROM cohort c JOIN memories s ON s.memory_id = $6
              ORDER BY c.embedding <=> $1::vector, c.memory_id LIMIT $7",
        )
        .bind(&vector)
        .bind(subject.try_get::<String, _>("owner_id")?)
        .bind(subject.try_get::<String, _>("scope")?)
        .bind(subject.try_get::<Option<String>, _>("project_id")?)
        .bind(&kind)
        .bind(memory_id)
        .bind(CANDIDATES as i64)
        .bind(subject.try_get::<Option<String>, _>("chat_id_hash")?)
        .fetch_all(&mut *tx)
        .await?;
        for row in neighbours {
            let neighbour: String = row.try_get("memory_id")?;
            let cosine = row.try_get::<f64, _>("cosine")? as f32;
            if band(cosine).is_none()
                || opposite_polarity(
                    &claim,
                    &format!(
                        "{} {}",
                        row.try_get::<&str, _>("title")?,
                        row.try_get::<&str, _>("summary")?
                    ),
                )
            {
                continue;
            }
            if declared_contradiction(&mut tx, memory_id, &neighbour).await? {
                continue;
            }
            let related: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM links WHERE relation='relates' AND ((source_id=$1 AND target_id=$2) OR (source_id=$2 AND target_id=$1)))")
                .bind(memory_id).bind(&neighbour).fetch_one(&mut *tx).await?;
            if related {
                continue;
            }
            // Same-cohort pairs are not superseded. Save-time merge is the writer for that.
            let done = sqlx::query(
                "INSERT INTO links (source_id, target_id, relation, origin)
                 SELECT $1, $2, 'relates', 'auto'
                  WHERE NOT EXISTS (SELECT 1 FROM links WHERE relation = 'relates'
                                     AND ((source_id = $1 AND target_id = $2) OR (source_id = $2 AND target_id = $1)))",
            )
            .bind(memory_id)
            .bind(&neighbour)
            .execute(&mut *tx)
            .await?;
            if done.rows_affected() == 1 {
                out.related.push(neighbour);
            }
        }
        tx.commit().await?;
        out.promoted = self.promote_memory(memory_id).await?;
        // A copy's source count only changes when something is promoted or superseded here; the
        // sweep covers every other change.
        if out.promoted.is_some() || !out.superseded.is_empty() {
            self.reconcile_promoted().await?;
        }
        Ok(out)
    }

    /// Global promotion (apps/docs/content/v{version}/technical/index.mdx): a project rule or gotcha written by an agent whose
    /// near-identical twin lives in another project (any owner) yields one global copy linked to
    /// both. Only `scope = project` memories of kind rule or gotcha are ever read as twins or
    /// promoted; the copy goes through the same redaction as every save. Returns the copy's id.
    pub async fn promote_memory(&self, memory_id: &str) -> Result<Option<String>> {
        let mut lock = self.pool.begin().await?;
        // The same iterative scan as retrieval: the visibility filters below must not run only
        // over the index's first `ef_search` hits.
        sqlx::query(
            "SELECT set_config('hnsw.iterative_scan', 'relaxed_order', true),
                    set_config('hnsw.ef_search', '100', true),
                    set_config('hnsw.max_scan_tuples', '20000', true)",
        )
        .execute(&mut *lock)
        .await?;
        let active = crate::memory::active_project_memory("m");
        let rows = sqlx::query(&format!(
            "{MEMORY_SELECT_WITH_DETAIL} WHERE m.memory_id = $1 AND {active} AND m.scope = 'project' AND m.kind IN ('rule','gotcha')
                AND m.origin = 'agent' AND m.rank <> 'candidate' AND m.status = 'active' AND m.stale_cause IS NULL AND m.embedding IS NOT NULL"
        ))
        .bind(memory_id)
        .fetch_all(&mut *lock)
        .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let source = memory_from_row(row)?;
        let (vector, project): (String, String) =
            sqlx::query_as("SELECT embedding::text, project_id FROM memories WHERE memory_id = $1")
                .bind(memory_id)
                .fetch_one(&mut *lock)
                .await?;
        // The same shape as the retrieval vector channel (a materialised CTE ordered by a bound
        // vector, with iterative scan on) so the filters never run over the index's first hits only.
        let twins = sqlx::query(&format!(
            "WITH c AS MATERIALIZED (
                 SELECT m.memory_id, m.embedding <=> $1::vector AS dist
                   FROM memories m
                  WHERE m.embedding IS NOT NULL AND m.scope = 'project' AND m.project_id <> $2
                    AND m.kind = $3 AND m.status = 'active' AND m.stale_cause IS NULL AND m.origin = 'agent' AND m.rank <> 'candidate' AND {active}
                  ORDER BY m.embedding <=> $1::vector LIMIT 5)
             {MEMORY_SELECT_WITH_DETAIL} JOIN c ON c.memory_id = m.memory_id
              WHERE 1 - c.dist >= $4 ORDER BY c.dist, m.memory_id"
        ))
        .bind(&vector)
        .bind(&project)
        .bind(source.kind.as_str())
        .bind(f64::from(PROMOTE_AT))
        .fetch_all(&mut *lock)
        .await?;
        if twins.is_empty() {
            return Ok(None);
        }
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT name, repository FROM projects")
            .fetch_all(&mut *lock)
            .await?;
        let mut names = Vec::new();
        for (name, repository) in rows {
            names.push(name);
            if let Some((_, rest)) = repository.split_once('/') {
                names.push(rest.to_owned());
            }
        }
        let claim = format!("{} {}", source.title, source.summary);
        let mut chosen = None;
        for row in twins {
            let twin = memory_from_row(&row)?;
            if !duplicate_claim(&claim, &format!("{} {}", twin.title, twin.summary))
                || declared_contradiction(&mut lock, &source.id, &twin.id).await?
            {
                continue;
            }
            let published = newer(&source, &twin);
            let text = format!(
                "{}\n{}\n{}\n{}\n{}",
                published.title,
                published.summary,
                published.reason,
                published.detail,
                published.fields.text()
            );
            if cairn_core::memory::kind::library_guard(&text, &names).is_ok() {
                chosen = Some(twin);
                break;
            }
        }
        let Some(twin) = chosen else {
            return Ok(None);
        };
        // Only a memory with an eligible twin takes the lock for promotions of its own kind.
        lock_promotion(&mut lock, source.kind.as_str()).await?;
        crate::project::lock_memory_projects(&mut lock, &[memory_id, &twin.id]).await?;
        // An existing copy (live or withdrawn) is reused: first the one already linked to either
        // source (it may not be embedded yet), then the nearest embedded one.
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT g.memory_id FROM memories g
              WHERE g.scope = 'global' AND g.origin = 'system' AND g.kind = $3 AND g.status = 'active'
                AND (EXISTS (SELECT 1 FROM links l WHERE l.source_id = g.memory_id AND l.target_id = ANY($4))
                     OR (g.embedding IS NOT NULL
                         AND 1 - (g.embedding <=> (SELECT embedding FROM memories WHERE memory_id = $1)) >= $2))
              ORDER BY EXISTS (SELECT 1 FROM links l WHERE l.source_id = g.memory_id AND l.target_id = ANY($4)) DESC,
                       g.memory_id LIMIT 1",
        )
        .bind(memory_id)
        .bind(f64::from(PROMOTE_AT))
        .bind(source.kind.as_str())
        .bind([source.id.as_str(), twin.id.as_str()])
        .fetch_optional(&mut *lock)
        .await?;
        let global = match existing {
            Some(id) => id,
            None => {
                // Committed first: the copy is saved on another connection.
                ensure_system_owner(&self.pool).await?;
                let input = global_copy(&source, &twin);
                self.save_as(
                    SYSTEM_OWNER,
                    input,
                    &WorkContext::default(),
                    SaveSource::System,
                    None,
                    None,
                    None,
                )
                .await?
                .id
            }
        };
        let mut added = 0;
        for target in [&source.id, &twin.id] {
            added += usize::from(
                insert_link(&mut lock, &global, target, Relation::Relates, false).await?,
            );
        }
        lock.commit().await?;
        if added > 0 {
            self.record_audit(
                &source.owner,
                None,
                "memory_promoted",
                Some(&global),
                serde_json::json!({"global_id": global, "sources": [source.id, twin.id], "ids": [source.id, twin.id]}),
            )
            .await?;
        }
        Ok(Some(global))
    }

    /// Promoted copies stay `active` and keep their `relates` links. Nothing is hidden for age or
    /// for a source count. Returns `(0, 0)`.
    pub async fn reconcile_promoted(&self) -> Result<(usize, usize)> {
        Ok((0, 0))
    }
}

fn newer<'a>(a: &'a Memory, b: &'a Memory) -> &'a Memory {
    if (a.created_us, &a.id) >= (b.created_us, &b.id) {
        a
    } else {
        b
    }
}

/// The global copy: the newer source's text only. No evidence is copied (paths, commits and URLs
/// belong to a project; the hidden links to the sources already record where it came from), and
/// the redaction in `save_as` runs over the text again.
fn global_copy(a: &Memory, b: &Memory) -> SaveInput {
    let newer = newer(a, b);
    SaveInput {
        kind: newer.kind,
        title: newer.title.clone(),
        summary: newer.summary.clone(),
        reason: newer.reason.clone(),
        detail: (!newer.detail.is_empty()).then(|| newer.detail.clone()),
        fields: Some(newer.fields.to_json()),
        evidence: Vec::new(),
        supersedes: None,
        contradicts: None,
        scope: Some(Scope::Global),
        aliases: Vec::new(),
        applies_when: Default::default(),
        hold: false,
    }
}

async fn declared_contradiction(tx: &mut PgConnection, a: &str, b: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM links WHERE relation = 'contradicts'
                         AND ((source_id = $1 AND target_id = $2) OR (source_id = $2 AND target_id = $1)))",
    )
    .bind(a)
    .bind(b)
    .fetch_one(tx)
    .await?)
}
