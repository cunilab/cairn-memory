//! Open work: what `work_update` changes, what a session gets at its start, and what Cairn reads from a
//! session when no agent said it.

use super::here::Here;
use super::{Asker, V2, refused};
use crate::{Result, epoch};
use cairn_core::capture::Observation;
use cairn_core::v2::checked::Look;
use cairn_core::v2::recall::Opening;
use cairn_core::v2::work::{self, QUIET_DAYS, SHOWN, Update, Work, WorkState};
use cairn_core::v2::{At, Origin, Refusal, Why, budget, code};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

/// The branch in `feat/cart@3f2a…`. A branch can hold an `@` itself.
const BRANCH: &str = "nullif(substring(w.checkout FROM '^(.*)@[^@]+$'), 'detached')";
/// Work that one person has at once, in the app and in `cairn work`.
const LISTED: i64 = 100;

fn select(rest: &str) -> String {
    format!(
        "SELECT w.*, {BRANCH} AS branch, p.name AS project_name, w.person_id = me() AS mine, {} AS at,
                w.updated_at < now() - interval '{QUIET_DAYS} days' AS quiet
           FROM works w LEFT JOIN projects p USING (project_id) {rest}",
        epoch!("w.updated_at")
    )
}

fn read(row: &PgRow) -> Work {
    Work {
        code: row.get("code"),
        goal: row.get("goal"),
        next: row.get("next"),
        done: row.get("done"),
        open: row.get("open"),
        dead_end: row.get("dead_end"),
        state: match (row.get::<&str, _>("state"), row.get("quiet")) {
            ("done", _) => WorkState::Done,
            (_, true) => WorkState::Quiet,
            _ => WorkState::Active,
        },
        shared: row.get("shared"),
        mine: row.get::<Option<bool>, _>("mine").unwrap_or_default(),
        worker: row.get("worker"),
        project: row.get("project_name"),
        branch: row.get("branch"),
        parent: row.get("parent"),
        at: row.get("at"),
    }
}

impl V2 {
    /// `work_update`.
    pub async fn update_work(&self, who: &Asker, update: Update) -> Result<Work> {
        let update = update.checked()?;
        if who.at.origin == Origin::Automation {
            return Err(Refusal::new(
                Why::Forbidden,
                "A script makes no work and changes none. It belongs to a person or a worker.",
            )
            .into());
        }
        if !who.at.owner_speaks() {
            return Err(Refusal::new(
                Why::NeedsPerson,
                "Somebody else speaks here. Only the person whose work it is can change it.",
            )
            .into());
        }
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let here = Here::find(db, who).await?;
        let found = match &update.code {
            Some(code) => Some(named(db, code).await?),
            None => find(db, who, &here, &update).await?,
        };
        let code = match found {
            Some((work, by_itself)) => change(db, work, by_itself, &update).await?,
            None => {
                let goal = update.goal.clone().ok_or_else(|| {
                    Refusal::new(
                        Why::Validation,
                        "This session has no open work yet. Say its `goal`, or the `code` of one.",
                    )
                })?;
                let mut work = Work {
                    goal,
                    ..Work::default()
                };
                work.change(&update);
                begin(db, who, &here, &work, false).await?
            }
        };
        let (work, _) = one(db, "WHERE w.code = $1", &code)
            .await?
            .expect("the work that was just written");
        tx.commit().await?;
        Ok(work)
    }

    /// Mine, and what others shared with a project of mine. The newest first.
    pub async fn works(&self, who: &Asker, all: bool) -> Result<Vec<Work>> {
        if !who.at.private() {
            return Ok(Vec::new());
        }
        let mut tx = self.ask(who).await?;
        let rows = sqlx::query(&select(
            "WHERE ($1 OR w.state <> 'done') ORDER BY w.state = 'done', w.updated_at DESC, w.code LIMIT $2",
        ))
        .bind(all)
        .bind(LISTED)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows.iter().map(read).collect())
    }

    /// Keeps the work of a session up to date when its agent doesn't. It runs at the end of a turn and of a
    /// session, with what the session did.
    pub async fn work_from(
        &self,
        account: &str,
        session: &str,
        events: &[Observation],
    ) -> Result<()> {
        let Some(last) = events.last() else {
            return Ok(());
        };
        let context = &last.context;
        // A chat has no folder and no branch. Its agent says what it works on.
        if context.chat.is_some() {
            return Ok(());
        }
        let mut who = Asker {
            account: account.to_owned(),
            device: None,
            app: false,
            at: At {
                session: Some(session.to_owned()),
                project: context.project_id.clone(),
                branch: context.branch.clone(),
                checkout: Some(match &context.worktree {
                    Some(folder) => format!(
                        "{}@{folder}",
                        context.branch.as_deref().unwrap_or("detached")
                    ),
                    None => session.to_owned(),
                }),
                ..At::default()
            },
        };
        who.at.origin = match context.origin.as_deref() {
            Some(_) if !context.worker => Origin::Automation,
            Some(_) => Origin::Worker,
            None => Origin::Person,
        };
        let who = self.recognize(who).await?;
        if who.at.origin == Origin::Automation {
            return Ok(());
        }
        let Some(seen) = work::seen(events, who.at.origin == Origin::Worker) else {
            return Ok(());
        };
        let mut tx = self.ask(&who).await?;
        let db = &mut *tx;
        let here = Here::find(db, &who).await?;
        let asked = Update {
            goal: seen.goal.clone(),
            ..Update::default()
        };
        let Some((mut work, by_itself)) = (match at_hand(db, &who, &here).await? {
            // This session has one already, and its first message is still the same.
            Some(mine) if mine.2 => Some((mine.0, mine.1)),
            Some(other) if seen.goal.is_none() => Some((other.0, other.1)),
            _ => find(db, &who, &here, &asked).await?,
        }) else {
            if let Some(goal) = seen.goal {
                let work = Work {
                    goal,
                    next: seen.next.unwrap_or_default(),
                    open: seen.open,
                    dead_end: seen.dead_end,
                    ..Work::default()
                };
                begin(db, &who, &here, &work, true).await?;
            }
            tx.commit().await?;
            return Ok(());
        };
        // What an agent wrote during this turn is newer than what it said at the end.
        let turn = events
            .iter()
            .rev()
            .find(|event| event.kind == cairn_core::capture::CaptureKind::Prompt)
            .map_or(0, |event| event.captured_at);
        if !by_itself && work.at >= turn {
            return Ok(());
        }
        let before = work.clone();
        if let Some(next) = seen.next {
            work.next = next;
        }
        if !seen.open.is_empty() {
            work.open = seen.open;
        }
        work.change(&Update {
            dead_end: seen.dead_end,
            ..Update::default()
        });
        if work != before || work.state == WorkState::Quiet {
            write(db, &work, by_itself).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

async fn one(db: &mut PgConnection, rest: &str, code: &str) -> Result<Option<(Work, bool)>> {
    let row = sqlx::query(&select(rest))
        .bind(code)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|row| (read(&row), row.get("by_itself"))))
}

/// The open work with this goal, or the work of this session.
async fn find(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
    update: &Update,
) -> Result<Option<(Work, bool)>> {
    let Some(goal) = &update.goal else {
        return Ok(at_hand(db, who, here)
            .await?
            .map(|(work, by_itself, _)| (work, by_itself)));
    };
    let rows = sqlx::query(&select(
        "WHERE w.person_id = me() AND w.project_id IS NOT DISTINCT FROM $1 AND w.state <> 'done' AND w.worker = $2
          ORDER BY w.updated_at DESC FOR UPDATE OF w",
    ))
    .bind(&here.project)
    .bind(who.at.origin == Origin::Worker)
    .fetch_all(&mut *db)
    .await?;
    let same = rows
        .iter()
        .find(|row| work::same(&row.get::<String, _>("goal"), goal));
    if let Some(row) = same {
        return Ok(Some((read(row), row.get("by_itself"))));
    }
    // Cairn read a goal from the first message, and now the agent names it better.
    let mine = at_hand(db, who, here).await?;
    Ok(mine
        .filter(|(_, by_itself, of_session)| *by_itself && *of_session)
        .map(|(work, by_itself, _)| (work, by_itself)))
}

/// What this session works on: its own work, else the newest in this folder, else on this branch. The last
/// flag tells if the session began it itself.
async fn at_hand(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
) -> Result<Option<(Work, bool, bool)>> {
    let row = sqlx::query(&select(&format!(
        "WHERE w.person_id = me() AND w.project_id IS NOT DISTINCT FROM $1 AND w.state <> 'done' AND w.worker = $2
           AND (w.session_id = ctx('session') OR w.checkout = $3 OR {BRANCH} = $4)
         ORDER BY w.session_id IS NOT DISTINCT FROM ctx('session') DESC, w.checkout = $3 DESC, w.updated_at DESC LIMIT 1 FOR UPDATE OF w"
    )))
    .bind(&here.project)
    .bind(who.at.origin == Origin::Worker)
    .bind(&who.at.checkout)
    .bind(&who.at.branch)
    .fetch_optional(&mut *db)
    .await?;
    Ok(row.map(|row| {
        let session: Option<String> = row.get("session_id");
        let own = session.is_some() && session == who.at.session;
        (read(&row), row.get("by_itself"), own)
    }))
}

/// The work with this code, if this session may change it.
async fn named(db: &mut PgConnection, code: &str) -> Result<(Work, bool)> {
    if let Some(found) = one(db, "WHERE w.code = $1 FOR UPDATE OF w", code).await? {
        return Ok(found);
    }
    // To lock it is to change it. So what isn't found may still be there to read.
    let refusal = match one(db, "WHERE w.code = $1", code).await? {
        Some(_) => Refusal::new(
            Why::Forbidden,
            format!("{code} isn't yours to change. Start your own with another `goal`."),
        ),
        None => Refusal::new(
            Why::NotFound,
            format!("There is no work with the code {code}."),
        ),
    };
    Err(refusal.into())
}

async fn change(
    db: &mut PgConnection,
    mut work: Work,
    by_itself: bool,
    update: &Update,
) -> Result<String> {
    if update.shared == Some(true) && work.project.is_none() {
        return Err(no_project().into());
    }
    work.change(update);
    write(db, &work, by_itself && update.goal.is_none()).await?;
    Ok(work.code)
}

fn no_project() -> Refusal {
    Refusal::new(
        Why::Validation,
        "This work belongs to no project, so there is nobody to share it with.",
    )
}

async fn write(db: &mut PgConnection, work: &Work, by_itself: bool) -> Result<()> {
    sqlx::query(
        "UPDATE works SET goal = $2, next = $3, done = $4, open = $5, dead_end = $6, state = $7, shared = $8, by_itself = $9,
                updated_at = now() WHERE code = $1",
    )
    .bind(&work.code)
    .bind(&work.goal)
    .bind(&work.next)
    .bind(&work.done)
    .bind(&work.open)
    .bind(&work.dead_end)
    .bind(match work.state {
        WorkState::Done => "done",
        _ => "active",
    })
    .bind(work.shared)
    .bind(by_itself)
    .execute(db)
    .await
    .map_err(refused)?;
    Ok(())
}

async fn begin(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
    work: &Work,
    by_itself: bool,
) -> Result<String> {
    if work.shared && here.project.is_none() {
        return Err(no_project().into());
    }
    let names: Vec<String> = (0..8)
        .map(|_| code::new_code(4))
        .chain((0..16).map(|_| code::new_code(5)))
        .collect();
    let checkout = who
        .at
        .checkout
        .as_deref()
        .or(who.at.session.as_deref())
        .unwrap_or("here");
    let code: String = sqlx::query_scalar(
        "INSERT INTO works (code, person_id, project_id, session_id, checkout, worker, parent, goal, next, done, open, dead_end,
                            state, shared, by_itself)
         VALUES (free_code($1), me(), $2, ctx('session'), $3, $4,
                 (SELECT code FROM works WHERE person_id = me() AND session_id = $5 AND state <> 'done' ORDER BY updated_at DESC LIMIT 1),
                 $6, $7, $8, $9, $10, $11, $12, $13) RETURNING code",
    )
    .bind(&names)
    .bind(&here.project)
    .bind(checkout)
    .bind(who.at.origin == Origin::Worker)
    .bind(&who.at.parent)
    .bind(&work.goal)
    .bind(&work.next)
    .bind(&work.done)
    .bind(&work.open)
    .bind(&work.dead_end)
    .bind(if work.state == WorkState::Done { "done" } else { "active" })
    .bind(work.shared)
    .bind(by_itself)
    .fetch_one(db)
    .await
    .map_err(refused)?;
    Ok(code)
}

/// Mine first, then what somebody shared. A worker's work comes only where the worker stopped, and a worker
/// gets only that.
pub(super) async fn opening(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
    opening: &mut Opening,
) -> Result<()> {
    if !who.at.private() || who.at.origin == Origin::Automation {
        return Ok(());
    }
    let rows = sqlx::query(&select(&format!(
        "WHERE w.project_id IS NOT DISTINCT FROM $1 AND w.state <> 'done' AND w.updated_at > now() - interval '{QUIET_DAYS} days'
           AND (w.worker OR NOT $2) AND (NOT w.worker OR w.checkout = $3 OR {BRANCH} = $4)
         ORDER BY w.person_id = me() DESC, w.worker = $2 DESC, w.checkout = $3 DESC, w.updated_at DESC, w.code LIMIT $5"
    )))
    .bind(&here.project)
    .bind(who.at.origin == Origin::Worker)
    .bind(&who.at.checkout)
    .bind(who.at.side_branch())
    .bind(SHOWN as i64)
    .fetch_all(db)
    .await?;
    let most = budget::WORK / SHOWN - 1;
    opening.work = rows.iter().map(|row| read(row).row(most)).collect();
    Ok(())
}

/// My work on other branches. It is over when its branch was merged, or is gone from this folder.
pub(super) async fn looks(db: &mut PgConnection, who: &Asker, here: &Here) -> Result<Vec<Look>> {
    let folder = who
        .at
        .checkout
        .as_deref()
        .and_then(|checkout| checkout.rsplit_once('@'))
        .map(|(_, folder)| folder);
    let rows: Vec<(String, String, i64, bool)> = sqlx::query_as(&format!(
        "SELECT w.code, {BRANCH}, {}, w.checkout = {BRANCH} || '@' || $2 FROM works w
          WHERE w.person_id = me() AND w.project_id = $1 AND w.state <> 'done' AND {BRANCH} <> $3
          ORDER BY w.updated_at DESC LIMIT 20",
        epoch!("w.began_at")
    ))
    .bind(&here.project)
    .bind(folder.unwrap_or_default())
    .bind(&who.at.branch)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(code, branch, since, from_here)| Look {
            code,
            branch: Some(branch),
            since,
            from_here,
            checks: Vec::new(),
        })
        .collect())
}

/// The branch of this work is merged or gone.
pub(super) async fn over(db: &mut PgConnection, code: &str) -> Result<()> {
    sqlx::query("UPDATE works SET state = 'done', updated_at = now() WHERE code = $1 AND person_id = me() AND state <> 'done'")
        .bind(code)
        .execute(db)
        .await?;
    Ok(())
}
