//! What Cairn learns from the commands of a session: errors and how they ended, warnings that were wrong, if
//! an advice helped, and which commands work here. Nobody saves any of it.

use super::here::Here;
use super::recall::Found;
use super::{Asker, days};
use crate::Result;
use cairn_core::v2::ran::{self, Again, Before, Ended, Heard, Ran, Try, Used, Worked};
use cairn_core::v2::recall::{Ask, Left, SeenError};
use cairn_core::v2::{Refusal, Why, command};
use sqlx::PgConnection;

/// One of so many lessons is held back after a failed command, until it is known if they help.
const HOLD_ONE_IN: i32 = 5;
/// So many words of an error and its command are kept.
const LINE: usize = 200;

fn short(text: &str) -> String {
    text.trim().chars().take(LINE).collect()
}

fn is_name(error: &str) -> bool {
    error.len() == 16
        && error
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// This session met an error. Says what ended it in earlier ones.
pub(super) async fn met(
    db: &mut PgConnection,
    who: &Asker,
    project: &str,
    line: &str,
    error: &SeenError,
) -> Result<Option<String>> {
    let (Some(name), Some(session)) = (&error.name, &who.at.session) else {
        return Ok(None);
    };
    let command = error
        .command
        .clone()
        .or_else(|| command::commands(line).into_iter().next());
    let Some(command) = command.filter(|command| is_name(name) && !command.trim().is_empty())
    else {
        return Ok(None);
    };
    sqlx::query("INSERT INTO errors (project_id, error, command, line) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING")
        .bind(project)
        .bind(name)
        .bind(short(&command))
        .bind(short(&error.line))
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO error_ends (project_id, error, session_id, person_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(project)
    .bind(name)
    .bind(session)
    .bind(&who.account)
    .execute(&mut *db)
    .await?;
    let before: Vec<(String, String, i64, i64, String)> = sqlx::query_as(
        "SELECT what, kind, times, sessions, to_char(last_at, 'YYYY-MM-DD') FROM seen_before($1, $2, $3)",
    )
    .bind(project)
    .bind(name)
    .bind(session)
    .fetch_all(db)
    .await?;
    let before: Vec<Before> = before
        .into_iter()
        .map(|(what, kind, times, sessions, last)| Before {
            what,
            kind,
            times,
            sessions,
            last,
        })
        .collect();
    Ok(ran::seen_before(&before))
}

/// To know if Cairn helps, some cases get no help. Never a rule, and never a warning. `None` when there was
/// nothing to say. The same error in the same session is always the same case.
pub(super) async fn hold_back(
    db: &mut PgConnection,
    who: &Asker,
    ask: &Ask,
    found: &mut Found,
) -> Result<Option<bool>> {
    let is_lesson = |found: &Found, code: &str, command: &Option<String>| {
        command.is_none() && !found.always.contains(code)
    };
    let lessons: Vec<String> = found
        .codes
        .iter()
        .filter(|(code, command)| is_lesson(found, code, command))
        .map(|(code, _)| code.clone())
        .collect();
    // A rule can be found by the words of an error too.
    let rules: Vec<String> =
        sqlx::query_scalar("SELECT code FROM items WHERE rule AND code = ANY($1)")
            .bind(&lessons)
            .fetch_all(&mut *db)
            .await?;
    let lessons: Vec<String> = lessons
        .into_iter()
        .filter(|code| !rules.contains(code))
        .collect();
    // The next try must be known again, or the case is worth nothing.
    let countable = ask
        .error
        .as_ref()
        .is_some_and(|error| error.command.is_some());
    if !countable || lessons.is_empty() && found.lines.is_empty() {
        return Ok(None);
    }
    let one_in: i32 =
        sqlx::query_scalar("SELECT coalesce((SELECT hold_one_in FROM does_it_help()), $1)")
            .bind(HOLD_ONE_IN)
            .fetch_one(&mut *db)
            .await?;
    let error = ask.error.as_ref();
    let hash = cairn_core::id::sha256_hex(&[
        who.at.session.as_deref().unwrap_or_default(),
        error
            .and_then(|error| error.name.as_deref())
            .unwrap_or_default(),
        ask.command.as_deref().unwrap_or_default(),
    ]);
    let draw = u32::from_str_radix(&hash[..8], 16).expect("hex digits");
    let held = draw.is_multiple_of(one_in.max(1) as u32);
    if held {
        found.lines.clear();
        found.codes.retain(|(code, _)| !lessons.contains(code));
        for code in &lessons {
            found.leave(code, Left::HeldOut);
        }
    }
    Ok(Some(held))
}

/// What a session reports about its commands.
pub(super) async fn note(
    db: &mut PgConnection,
    who: &Asker,
    here: &Here,
    ran: &Ran,
) -> Result<Heard> {
    let most = ran::MOST;
    let too_many = [
        ran.ended.len(),
        ran.again.len(),
        ran.tries.len(),
        ran.used.len(),
    ]
    .iter()
    .any(|n| *n > most);
    if too_many {
        return Err(Refusal::new(Why::TooLong, "One report holds at most 20 of each kind.").into());
    }
    let mut heard = Heard::default();
    // Others read or speak here. What happened in front of them teaches nobody.
    if !who.at.private() || who.at.session.is_none() {
        return Ok(heard);
    }
    for again in &ran.again {
        alarm(db, who, again).await?;
    }
    for one in &ran.tries {
        tried(db, one).await?;
    }
    for used in &ran.used {
        followed(db, who, here, used).await?;
    }
    if let Some(project) = &here.project {
        for ended in &ran.ended {
            if over(db, project, ended).await? && !known(db, here, project, &ended.error).await? {
                heard.worth_saving.push(ended.error.clone());
            }
        }
        if let Some(job) = &ran.job {
            works_here(db, who, project, job).await?;
        }
    }
    // Recorded commands can arrive after the save that they prove.
    sqlx::query(
        "SELECT attach_source(code) FROM items i WHERE saved_by = $1 AND session_id = ctx('session') AND NOT general
            AND created_at > now() - interval '1 hour' AND NOT EXISTS (SELECT 1 FROM item_source s WHERE s.code = i.code AND s.kind = 'worked')",
    )
    .bind(&who.account)
    .execute(db)
    .await?;
    Ok(heard)
}

/// A memory warned, and the command ran again. The first run after the warning says if it was right.
async fn alarm(db: &mut PgConnection, who: &Asker, again: &Again) -> Result<()> {
    let new = sqlx::query(
        "INSERT INTO item_alarms (code, command, session_id, worked)
         SELECT $1, $2, ctx('session'), $3 WHERE EXISTS (SELECT 1 FROM items WHERE code = $1) ON CONFLICT DO NOTHING",
    )
    .bind(&again.code)
    .bind(&again.command)
    .bind(again.worked)
    .execute(&mut *db)
    .await?;
    if new.rows_affected() == 0 {
        return Ok(());
    }
    let day: Option<String> = sqlx::query_scalar(
        "SELECT max(at)::date::text FROM deliveries WHERE code = $1 AND session_id = ctx('session') AND command = $2 AND shown",
    )
    .bind(&again.code)
    .bind(&again.command)
    .fetch_one(&mut *db)
    .await?;
    // Until it came back, the mistake counted as avoided, on the day of the warning.
    if let Some(day) = day {
        sqlx::query("UPDATE person_days SET avoided = greatest(avoided - 1, 0) WHERE person_id = $1 AND day = $2::date")
            .bind(&who.account)
            .bind(day)
            .execute(&mut *db)
            .await?;
        days::count(db, &who.account, "came_back").await?;
    }
    Ok(())
}

async fn tried(db: &mut PgConnection, one: &Try) -> Result<()> {
    let steps = i32::from(one.steps.unwrap_or_default().min(ran::STEPS));
    let (cases, ok) = (
        i32::from(one.worked.is_some()),
        i32::from(one.worked == Some(true)),
    );
    let (shown, held) = if one.held { (0, 1) } else { (1, 0) };
    sqlx::query(
        "INSERT INTO help_days (day, shown, shown_ok, held, held_ok, shown_steps, held_steps) VALUES (current_date, $1, $2, $3, $4, $5, $6)
         ON CONFLICT (day) DO UPDATE SET shown = help_days.shown + $1, shown_ok = help_days.shown_ok + $2, held = help_days.held + $3,
            held_ok = help_days.held_ok + $4, shown_steps = help_days.shown_steps + $5, held_steps = help_days.held_steps + $6",
    )
    .bind(cases * shown)
    .bind(ok * shown)
    .bind(cases * held)
    .bind(ok * held)
    .bind(steps * shown)
    .bind(steps * held)
    .execute(db)
    .await?;
    Ok(())
}

/// An advice was followed. After a failed command it counts for the memory. After a search, the words that
/// were typed lead to it from now on.
async fn followed(db: &mut PgConnection, who: &Asker, here: &Here, used: &Used) -> Result<()> {
    let seen: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT moment, command FROM deliveries WHERE code = $1 AND person_id = $2 AND session_id = ctx('session') AND shown ORDER BY at DESC",
    )
    .bind(&used.code)
    .bind(&who.account)
    .fetch_all(&mut *db)
    .await?;
    if let Some(project) = here
        .project
        .as_ref()
        .filter(|_| used.after_failure && !seen.is_empty())
    {
        sqlx::query("SELECT used($1, $2, $3)")
            .bind(&used.code)
            .bind(project)
            .bind(used.worked)
            .execute(&mut *db)
            .await?;
    }
    let searched = seen.iter().find(|(moment, _)| moment == "search");
    let Some((_, query)) = searched.filter(|_| used.worked) else {
        return Ok(());
    };
    if !seen.iter().any(|(moment, _)| moment != "search") {
        days::count(db, &who.account, "had_to_search").await?;
    }
    if let Some(query) = query {
        learn(db, &used.code, query).await?;
    }
    Ok(())
}

/// At most 5, and only what it isn't found by already.
async fn learn(db: &mut PgConnection, code: &str, query: &str) -> Result<()> {
    let ask: String = query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    if ask.chars().count() < 3 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO item_asks (code, kind, ask) SELECT $1, 'learned', $2
          WHERE (SELECT count(*) FROM item_asks WHERE code = $1 AND kind = 'learned') < 5
            AND NOT EXISTS (SELECT 1 FROM item_asks WHERE code = $1 AND lower(ask) = lower($2))
            AND NOT EXISTS (SELECT 1 FROM items WHERE code = $1 AND words @@ plainto_tsquery('english', $2))",
    )
    .bind(code)
    .bind(ask)
    .execute(db)
    .await?;
    Ok(())
}

/// The error is over in this session. True when it ended for at least the second time.
async fn over(db: &mut PgConnection, project: &str, ended: &Ended) -> Result<bool> {
    if !is_name(&ended.error) {
        return Ok(false);
    }
    let list = |from: &[String]| -> Vec<String> {
        let mut list: Vec<String> = from
            .iter()
            .map(|text| short(text))
            .filter(|text| !text.is_empty())
            .collect();
        list.truncate(ran::MOST);
        list
    };
    let (commands, files) = (list(&ended.commands), list(&ended.files));
    let done = sqlx::query(
        "UPDATE error_ends SET how = $3, steps = $4, commands = $5, files = $6, at = now()
          WHERE project_id = $1 AND error = $2 AND session_id = ctx('session') AND how = 'open'",
    )
    .bind(project)
    .bind(&ended.error)
    .bind(if commands.is_empty() && files.is_empty() {
        "again"
    } else {
        "changed"
    })
    .bind(i16::from(ended.steps))
    .bind(&commands)
    .bind(&files)
    .execute(&mut *db)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    Ok(sqlx::query_scalar("SELECT count(*) >= 2 FROM error_ends WHERE project_id = $1 AND error = $2 AND how <> 'open'")
        .bind(project)
        .bind(&ended.error)
        .fetch_one(db)
        .await?)
}

/// A memory would come at this error.
async fn known(db: &mut PgConnection, here: &Here, project: &str, error: &str) -> Result<bool> {
    let (command, line): (String, String) =
        sqlx::query_as("SELECT command, line FROM errors WHERE project_id = $1 AND error = $2")
            .bind(project)
            .bind(error)
            .fetch_one(&mut *db)
            .await?;
    super::recall::knows_error(db, here, &command, &line).await
}

/// It worked in this session. In the second one it can stand at the start of others.
async fn works_here(db: &mut PgConnection, who: &Asker, project: &str, job: &Worked) -> Result<()> {
    let Some(what) = ran::job_line(&job.command).and_then(|line| {
        let first = command::commands(&line).into_iter().next()?;
        ran::job(&first)
    }) else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO project_runs (project_id, job, command, last_session, bytes) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (project_id, job, command) DO UPDATE SET bytes = excluded.bytes, last_at = now(), last_session = excluded.last_session,
            sessions = project_runs.sessions + (project_runs.last_session <> excluded.last_session)::int",
    )
    .bind(project)
    .bind(what)
    .bind(job.command.trim())
    .bind(&who.at.session)
    .bind(i32::try_from(job.bytes).unwrap_or(i32::MAX))
    .execute(db)
    .await?;
    Ok(())
}

/// `works here: test `cargo test -q`, build `cargo build``, at most 4.
pub(super) async fn jobs_line(db: &mut PgConnection, project: &str) -> Result<Option<String>> {
    let jobs: Vec<(String, String)> = sqlx::query_as(
        "SELECT job, command FROM runs_here($1) ORDER BY array_position(ARRAY['test','build','lint','types','format','migrate','start'], job) LIMIT 4",
    )
    .bind(project)
    .fetch_all(db)
    .await?;
    let named: Vec<String> = jobs
        .iter()
        .map(|(job, command)| format!("{job} `{command}`"))
        .collect();
    Ok((!named.is_empty()).then(|| format!("works here: {}", named.join(", "))))
}
