//! Files that hang on memories: where a memory with one goes, who may send the bytes and who may open them. The
//! bytes themselves are in `crate::files`.

use super::{Asker, V2, refused};
use crate::Result;
use cairn_core::v2::file::{FileOf, FileState};
use cairn_core::v2::memory::NewFile;
use cairn_core::v2::{Origin, Refusal, Save, Space, Voice, Why};
use sqlx::{PgConnection, Row};
use std::collections::BTreeMap;

/// What the server does with the next part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub hash: String,
    /// Nothing to send: it is here already.
    pub have: bool,
}

impl V2 {
    /// Somebody wants to send a file. Only the one who saved it may, or anybody who could open one that was lost.
    pub async fn file_wanted(&self, who: &Asker, code: &str, n: i16) -> Result<Wanted> {
        let mut tx = self.ask(who).await?;
        let wants: Option<String> = sqlx::query_scalar("SELECT file_wants($1, $2)")
            .bind(code)
            .bind(i32::from(n))
            .fetch_one(&mut *tx)
            .await?;
        let hash: Option<String> =
            sqlx::query_scalar("SELECT hash FROM item_files WHERE code = $1 AND n = $2")
                .bind(code)
                .bind(n)
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        match (wants, hash) {
            (Some(wants), Some(hash)) => Ok(Wanted {
                hash,
                have: wants == "have",
            }),
            _ => Err(no_file(code, n).into()),
        }
    }

    /// The server has all of it and counted this hash, size and kind itself.
    pub async fn file_arrived(
        &self,
        who: &Asker,
        code: &str,
        n: i16,
        hash: &str,
        size: u64,
        kind: &str,
    ) -> Result<bool> {
        let mut tx = self.ask(who).await?;
        let arrived: bool = sqlx::query_scalar("SELECT file_arrived($1, $2, $3, $4, $5)")
            .bind(code)
            .bind(i32::from(n))
            .bind(hash)
            .bind(size as i64)
            .bind(kind)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(arrived)
    }

    pub async fn file(&self, who: &Asker, code: &str, n: i16) -> Result<FileOf> {
        let mut tx = self.ask(who).await?;
        let mut all = files_of(&mut tx, std::slice::from_ref(&code.to_owned())).await?;
        tx.commit().await?;
        let files = all.remove(code).unwrap_or_default();
        files
            .into_iter()
            .find(|file| file.n == n)
            .ok_or_else(|| no_file(code, n).into())
    }

    /// Which of these files has the server lost, that this person could open? A computer that has one sends it.
    pub async fn files_lost(
        &self,
        who: &Asker,
        hashes: &[String],
    ) -> Result<Vec<(String, i16, String)>> {
        let mut tx = self.ask(who).await?;
        let lost = sqlx::query_as(
            "SELECT DISTINCT ON (f.hash) f.code, f.n, f.hash FROM item_files f JOIN files b USING (hash)
              WHERE f.hash = ANY($1) AND NOT b.on_disk AND f.proven_at IS NOT NULL AND f.blanked_at IS NULL ORDER BY f.hash, f.code",
        )
        .bind(hashes)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(lost)
    }

    /// The whole file goes, in the app only. `Some(hash)`: nobody else uses these bytes, so they can go too.
    pub async fn blank_file(&self, who: &Asker, code: &str, n: i16) -> Result<Option<String>> {
        let mut tx = self.ask(who).await?;
        let hash: Option<String> =
            sqlx::query_scalar("SELECT hash FROM item_files WHERE code = $1 AND n = $2")
                .bind(code)
                .bind(n)
                .fetch_optional(&mut *tx)
                .await?;
        let done: Option<String> = sqlx::query_scalar("SELECT blank_file($1, $2)")
            .bind(code)
            .bind(i32::from(n))
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        match (done.as_deref(), hash) {
            (Some("gone"), Some(hash)) => Ok(Some(hash)),
            (Some(_), _) => Ok(None),
            _ => Err(no_file(code, n).into()),
        }
    }
}

fn no_file(code: &str, n: i16) -> Refusal {
    Refusal::new(Why::NotFound, format!("There is no file {n} at {code}."))
}

/// The files of these memories, for everyone who may read them.
pub(super) async fn files_of(
    db: &mut PgConnection,
    codes: &[String],
) -> Result<BTreeMap<String, Vec<FileOf>>> {
    let rows = sqlx::query(
        "SELECT f.code, f.n, f.hash, f.name, f.repo_path, f.proven_at IS NOT NULL AS proven, f.blanked_at IS NOT NULL AS blanked,
                b.size, b.kind, b.on_disk, CASE WHEN f.proven_at IS NULL AND f.blanked_at IS NULL THEN waits_on(f.code) END AS waits_on
           FROM item_files f LEFT JOIN files b USING (hash) WHERE f.code = ANY($1) ORDER BY f.code, f.n",
    )
    .bind(codes)
    .fetch_all(db)
    .await?;
    let mut all: BTreeMap<String, Vec<FileOf>> = BTreeMap::new();
    for row in rows {
        let state = match (row.get("blanked"), row.get("proven"), row.get("on_disk")) {
            (true, _, _) => FileState::Blanked,
            (_, false, _) => FileState::OnItsWay,
            (_, _, Some(true)) => FileState::Here,
            _ => FileState::Missing,
        };
        all.entry(row.get("code")).or_default().push(FileOf {
            n: row.get("n"),
            name: row.get("name"),
            hash: row.get("hash"),
            size: row.get::<Option<i64>, _>("size").map(|size| size as u64),
            kind: row.get("kind"),
            state,
            on: row.get("waits_on"),
            path: row.get("repo_path"),
            copy: None,
        });
    }
    Ok(all)
}

/// Hangs the files on a memory that was saved a moment ago. Those that this person could open already need no
/// sending.
pub(super) async fn add(
    db: &mut PgConnection,
    code: &str,
    files: &[NewFile],
) -> Result<Vec<FileOf>> {
    for (n, file) in files.iter().enumerate() {
        sqlx::query("SELECT add_file($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(code)
            .bind(n as i32 + 1)
            .bind(&file.hash)
            .bind(file.size as i64)
            .bind(&file.kind)
            .bind(&file.name)
            .bind(&file.path)
            .bind(&file.commit)
            .execute(&mut *db)
            .await
            .map_err(refused)?;
    }
    of_one(db, code).await
}

pub(super) async fn of_one(db: &mut PgConnection, code: &str) -> Result<Vec<FileOf>> {
    let mut all = files_of(db, std::slice::from_ref(&code.to_owned())).await?;
    Ok(all.remove(code).unwrap_or_default())
}

/// The same words again, with files. One that has none gets them, when it is this person's own.
pub(super) async fn same(
    db: &mut PgConnection,
    who: &Asker,
    code: &str,
    files: &[NewFile],
) -> Result<Vec<FileOf>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let there = of_one(db, code).await?;
    let has = |file: &NewFile| there.iter().any(|it| it.hash == file.hash);
    if files.iter().all(has) {
        return Ok(there);
    }
    let mine: bool = sqlx::query_scalar("SELECT saved_by = $2 FROM items WHERE code = $1")
        .bind(code)
        .bind(&who.account)
        .fetch_one(&mut *db)
        .await?;
    if there.is_empty() && mine {
        return add(db, code, files).await;
    }
    Err(Refusal::new(
        Why::Validation,
        format!(
            "{code} says the same words without this file. Say in `answer` what is in this one."
        ),
    )
    .into())
}

/// Files that the project has anyway: from its repository, or named by the person in this session.
async fn known_here(db: &mut PgConnection, who: &Asker, file: &NewFile) -> Result<bool> {
    if file.path.is_some() && (file.commit.is_some() || !is_private_elsewhere(db, file).await?) {
        return Ok(true);
    }
    if who.at.origin != Origin::Person || !who.at.owner_speaks() {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM observations WHERE session_id = ctx('session') AND kind = 'prompt'
            AND position(lower($1) IN lower(content)) > 0)",
    )
    .bind(&file.name)
    .fetch_one(db)
    .await?)
}

/// A private memory has the same bytes. Copied into the folder of a project they would get around the quote.
async fn is_private_elsewhere(db: &mut PgConnection, file: &NewFile) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM item_files f JOIN items i USING (code) LEFT JOIN spaces s USING (space_id)
                         WHERE f.hash = $1 AND f.blanked_at IS NULL AND coalesce(s.kind, 'chat') IN ('me', 'chat'))",
    )
    .bind(&file.hash)
    .fetch_one(db)
    .await?)
}

/// Where a memory with files goes when the agent names no place, and what it needs to go somewhere shared.
pub(super) async fn space(
    db: &mut PgConnection,
    who: &Asker,
    save: &Save,
    voice: Voice,
) -> Result<Option<Space>> {
    if save.files.is_empty()
        || !who.at.private()
        || matches!(save.space, Some(Space::Me | Space::Chat))
    {
        return Ok(save.space);
    }
    let mut private = None;
    for file in &save.files {
        if !known_here(db, who, file).await? {
            private = Some(&file.name);
            break;
        }
    }
    let Some(name) = private else {
        return Ok(save.space);
    };
    if save.space.is_none() && save.project.is_none() && !save.rule {
        return Ok(Some(Space::Me));
    }
    if matches!(voice, Voice::App | Voice::Said) {
        return Ok(save.space);
    }
    Err(Refusal::new(
        Why::NeedsPerson,
        format!(
            "{name} isn't in the repository, and the person didn't name it. Without `space` only they get it. To share it, quote their words in `said`."
        ),
    )
    .into())
}
