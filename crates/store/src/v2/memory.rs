//! Save, get and settle. Each runs in one transaction and locks the rows it may change.

use super::{Asker, Meaning, V2, file, nearest, refused};
use crate::{Result, StoreError, epoch};
use cairn_core::v2::memory::{Save, Space};
use cairn_core::v2::reply::{
    CheckShown, Memory, Near, Replaced, Saved, Settle, Settled, Shaken, Stands, Step,
};
use cairn_core::v2::settle::{self, Change, Checked, Known, Replace};
use cairn_core::v2::{Choice, Origin, Reason, Refusal, State, Voice, Why, code};
use sqlx::{PgConnection, Row};

/// Two agents that save at once may pick the same name or lock the same rows. Then the slower one starts over.
const TRIES: usize = 4;

/// Why two memories are a pair: an agent compared them.
const SAID: &str = "said by the agent";

/// Where a new memory goes.
pub(super) struct Goes {
    pub space: String,
    /// Mine, but shown only in this project.
    pub only_project: Option<String>,
    /// Only its members see where it was born.
    pub born_in: Option<String>,
}

impl V2 {
    pub async fn save(&self, who: &Asker, save: Save, meaning: Option<&Meaning>) -> Result<Saved> {
        let save = save.checked()?;
        for attempt in 1.. {
            match self.save_once(who, &save, meaning).await {
                Err(StoreError::Database(error)) if attempt < TRIES && again(&error) => {}
                result => return result,
            }
        }
        unreachable!("the last try returns")
    }

    async fn save_once(
        &self,
        who: &Asker,
        save: &Save,
        meaning: Option<&Meaning>,
    ) -> Result<Saved> {
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let voice = voice(db, who, save.said.as_deref()).await?;
        let save = &Save {
            space: file::space(db, who, save, voice).await?,
            ..save.clone()
        };
        let goes = where_to(db, who, save).await?;
        let save = &Save {
            topic: nearest::known_topic(db, &goes.space, &save.topic).await?,
            ..save.clone()
        };
        if let Some(day) = &save.until {
            let over: bool = sqlx::query_scalar("SELECT $1::date < current_date")
                .bind(day)
                .fetch_one(&mut *db)
                .await?;
            if over {
                return Err(
                    Refusal::new(Why::Validation, format!("`until` is over: {day}.")).into(),
                );
            }
        }
        let by_person = matches!(voice, Voice::App | Voice::Said);
        let carries = match &save.replaces {
            Some(code) if save.rule && !by_person => carries_on(db, who, code, save, &goes).await?,
            _ => None,
        };
        if save.rule && !by_person && carries.is_none() {
            return Err(needs_words().into());
        }
        if let Some(answer) = self::same_words(db, who, save, &goes).await? {
            tx.commit().await?;
            return Ok(answer);
        }

        let mut because = Vec::new();
        for reason in &save.because {
            because.push(real_code(db, reason).await?);
        }
        let other_speaker = who.at.place.as_ref().filter(|place| !place.owner);
        let speaker =
            other_speaker.map(|place| place.speaker.clone().unwrap_or_else(|| "unknown".into()));
        let heard = match (
            speaker.is_some() || save.outside,
            by_person && save.said.is_some() || who.app,
        ) {
            (true, _) => "outside",
            (_, true) => "person",
            _ => "work",
        };
        if heard == "outside" && (save.rule || save.stop || save.general) {
            return Err(Refusal::new(
                Why::FromOutside,
                "Text from outside can't be a rule, block a command or be general. Save it as a plain lesson.",
            )
            .into());
        }
        let about = match &save.about {
            Some(subject) => Some(known_subject(db, who, subject).await?),
            None => None,
        };
        let kept_here = if save.general {
            keeps_it_here(db, save).await?
        } else {
            None
        };
        let general = save.general
            && kept_here.is_none()
            && goes.only_project.is_none()
            && goes.space != "library";
        let script = who.at.origin == Origin::Automation;
        let (state, reason) = match (script, &save.older) {
            (true, _) => (State::Waiting, Some(Reason::Automated)),
            (_, Some(older)) if older.waits => (State::Waiting, Some(Reason::Unsure)),
            _ => (State::Current, None),
        };

        let names: Vec<String> = (0..16)
            .map(|_| code::new_code(4))
            .chain((0..16).map(|_| code::new_code(5)))
            .collect();
        let code: String = sqlx::query_scalar("SELECT free_code($1)")
            .bind(&names)
            .fetch_one(&mut *db)
            .await?;
        sqlx::query(
            "INSERT INTO items (code, space_id, only_project, rule, stop, answer, topic, more, instead_of, proof, said, said_by,
                                rule_from, for_role, heard_from, other_speaker, about, about_version, general, born_in, state,
                                state_reason, until, saved_by, device_id, agent, session_id, answer_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     (SELECT version FROM project_stack WHERE project_id = $18 AND subject = $17), $19, $20, $21, $22, $23::date,
                     $24, $25, $26, $27, $28)",
        )
        .bind(&code)
        .bind(&goes.space)
        .bind(&goes.only_project)
        .bind(save.rule)
        .bind(save.stop)
        .bind(&save.answer)
        .bind(&save.topic)
        .bind(&save.more)
        .bind(&save.instead_of)
        .bind(&save.proof)
        .bind(&save.said)
        .bind(by_person.then_some(&who.account))
        .bind(carries.as_deref())
        .bind(&save.for_role)
        .bind(heard)
        .bind(&speaker)
        .bind(&about)
        .bind(&goes.born_in)
        .bind(general)
        .bind(&goes.born_in)
        .bind(state.as_str())
        .bind(reason.map(Reason::as_str))
        .bind(&save.until)
        .bind(&who.account)
        .bind(&who.device)
        .bind(&who.at.agent)
        .bind(&who.at.session)
        .bind(save.answer_hash())
        .execute(&mut *db)
        .await
        .map_err(refused)?;
        if let Some(older) = &save.older {
            sqlx::query(
                "INSERT INTO item_origin (code, old_id, record, links, aliases, names, votes, usage)
                 VALUES ($1, $2, $3, '[]', '[]', '[]', '[]', '{}')",
            )
            .bind(&code)
            .bind(cairn_core::v2::older::id(&code))
            .bind(&older.record)
            .execute(&mut *db)
            .await
            .map_err(refused)?;
        }
        add_checks(db, &code, &save.check, save.held_commit.as_deref()).await?;
        add_names(db, &code, save).await?;
        add_asks(db, &code, &save.asks).await?;
        for reason in &because {
            rest_on(db, &code, reason, "because").await?;
        }
        if !save.check.is_empty() {
            proven(db, &code).await?;
        }
        // The command that failed and the one that worked, as this session recorded them.
        sqlx::query("SELECT attach_source($1)")
            .bind(&code)
            .execute(&mut *db)
            .await?;
        if let Some(main) = &save.except {
            let main = real_code(db, main).await?;
            rest_on(db, &code, &main, "except").await?;
            pair(db, who, &main, &code, Some(Choice::Both), SAID).await?;
        }

        let mut answer = Saved {
            code: code.clone(),
            state: Some(state),
            reason,
            kept_here,
            files: file::add(db, &code, &save.files).await?,
            about_project: match goes.space.starts_with("me_") && save.space.is_none() && !save.rule
            {
                true => names_project(db, &save.answer).await?,
                false => None,
            },
            ..Saved::default()
        };
        if let Some(old) = &save.replaces
            && !script
        {
            let old = real_code(db, old).await?;
            let done = replace(db, who, &code, &old, voice).await?;
            if !done.now {
                answer.state = Some(State::Waiting);
                answer.reason = Some(Reason::NeedsPerson);
            }
            answer.replaced = Some(done);
        }
        nearest::list(db, who, &goes, save, meaning, &mut answer).await?;
        tx.commit().await?;
        Ok(answer)
    }

    pub async fn get(&self, who: &Asker, code: &str) -> Result<Memory> {
        let mut tx = self.ask(who).await?;
        let code = real_code(&mut tx, code).await?;
        let memory = read(&mut tx, &code).await?;
        tx.commit().await?;
        Ok(memory)
    }

    pub async fn settle(&self, who: &Asker, code: &str, settle: &Settle) -> Result<Settled> {
        for attempt in 1.. {
            match self.settle_once(who, code, settle).await {
                Err(StoreError::Database(error)) if attempt < TRIES && again(&error) => {}
                result => return result,
            }
        }
        unreachable!("the last try returns")
    }

    async fn settle_once(&self, who: &Asker, code: &str, settle: &Settle) -> Result<Settled> {
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let code = real_code(db, code).await?;
        let said = match &settle.said {
            Some(said) => Some(cairn_core::v2::memory::line(
                "said",
                said,
                cairn_core::v2::memory::MAX_SAID,
            )?),
            None => None,
        };
        let voice = voice(db, who, said.as_deref()).await?;
        let answer = if settle.choice.is_about_two() {
            let other = match &settle.other {
                Some(other) => real_code(db, other).await?,
                None => only_open_pair(db, &code).await?,
            };
            settle_two(db, who, &code, &other, settle, voice).await?
        } else {
            settle_one(db, who, &code, settle, voice).await?
        };
        tx.commit().await?;
        Ok(answer)
    }
}

/// Worth another try: the name was taken in this moment, or two requests waited for each other.
fn again(error: &sqlx::Error) -> bool {
    let sqlx::Error::Database(db) = error else {
        return false;
    };
    match db.code().as_deref() {
        Some("40001" | "40P01") => true,
        Some("23505") => matches!(
            db.constraint(),
            Some("items_pkey" | "items_same_words" | "pairs_once" | "subjects_pkey")
        ),
        _ => false,
    }
}

fn needs_words() -> Refusal {
    Refusal::new(
        Why::NeedsPerson,
        "Only a person makes a rule. Put their exact words into `said`, or save it as a lesson.",
    )
}

/// Whose word this request is. Words that aren't in the messages of this session stop it, and nothing is saved.
async fn voice(db: &mut PgConnection, who: &Asker, said: Option<&str>) -> Result<Voice> {
    if who.app {
        return Ok(Voice::App);
    }
    if let Some(said) = said {
        let theirs = who.at.origin == Origin::Person && who.at.owner_speaks();
        if !theirs || !found_in_session(db, said).await? {
            return Err(Refusal::new(
                Why::SaidNotFound,
                "The person didn't write these words in this session. Quote them exactly, or save it as a lesson.",
            )
            .into());
        }
        return Ok(Voice::Said);
    }
    Ok(match who.at.origin {
        Origin::Automation => Voice::Script,
        _ => Voice::Agent,
    })
}

/// Case and spaces don't count. The access rules show only messages of this session's own account.
async fn found_in_session(db: &mut PgConnection, said: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM observations WHERE session_id = ctx('session') AND kind = 'prompt'
            AND position(lower(regexp_replace($1, '\\s+', ' ', 'g')) IN lower(regexp_replace(content, '\\s+', ' ', 'g'))) > 0)",
    )
    .bind(said)
    .fetch_one(db)
    .await?)
}

/// The space of a new memory: what the agent names, else what fits the place it works in.
async fn where_to(db: &mut PgConnection, who: &Asker, save: &Save) -> Result<Goes> {
    let at = &who.at;
    if let Some(project) = &save.project {
        if !at.private() {
            return Err(
                others_can_read("A project can't be named where others read or speak.").into(),
            );
        }
        let project = named_project(db, project).await?;
        return Ok(in_project(project));
    }
    let chat: Option<String> = sqlx::query_scalar("SELECT ctx('chat')")
        .fetch_one(&mut *db)
        .await?;
    let linked: Option<String> = match (&chat, at.private()) {
        (Some(chat), true) => {
            sqlx::query_scalar("SELECT linked_project FROM spaces WHERE space_id = $1")
                .bind(chat)
                .fetch_optional(&mut *db)
                .await?
                .flatten()
        }
        _ => None,
    };
    let here = at.project.clone().or(linked);
    let here = match here {
        Some(project) => match named_project(db, &project).await {
            Ok(project) => Some(project),
            Err(_) if save.space == Some(Space::Me) => None,
            Err(_) => {
                return Err(Refusal::new(
                    Why::NotFound,
                    "The project of this folder isn't on the server, or you aren't in it any more. `space: \"me\"` keeps it for the person alone.",
                )
                .into());
            }
        },
        None => None,
    };
    let space = save.space.unwrap_or(match (&here, &chat) {
        (Some(_), _) => Space::Project,
        (None, Some(_)) if save.rule || !at.private() => Space::Chat,
        _ => Space::Me,
    });
    if !at.private() && space != Space::Chat {
        return Err(others_can_read("Others read or speak here, so it stays in this chat.").into());
    }
    match space {
        Space::Project => here.map(in_project).ok_or_else(|| {
            Refusal::new(
                Why::Validation,
                "This isn't a project folder. Name one in `project`.",
            )
            .into()
        }),
        Space::Chat => match chat {
            Some(space) => Ok(Goes {
                space,
                only_project: None,
                born_in: None,
            }),
            None => Err(Refusal::new(Why::Validation, "This isn't a chat.").into()),
        },
        Space::Team => {
            let team: Option<String> = match &here {
                Some(project) => {
                    sqlx::query_scalar("SELECT team_id FROM projects WHERE project_id = $1")
                        .bind(project)
                        .fetch_one(&mut *db)
                        .await?
                }
                None => None,
            };
            match team {
                Some(team) => Ok(Goes {
                    space: format!("team_{team}"),
                    only_project: None,
                    born_in: here,
                }),
                None => Err(Refusal::new(
                    Why::Validation,
                    "This project has no team. Save it in the project.",
                )
                .into()),
            }
        }
        // A rule of mine counts everywhere. A lesson only where it was learned.
        Space::Me => Ok(Goes {
            space: format!("me_{}", who.account),
            only_project: here.clone().filter(|_| !save.rule),
            born_in: here,
        }),
    }
}

fn in_project(project: String) -> Goes {
    Goes {
        space: format!("in_{project}"),
        only_project: None,
        born_in: Some(project),
    }
}

fn others_can_read(text: &str) -> Refusal {
    Refusal::new(Why::OthersCanRead, text)
}

/// A project of mine, by its ID or its name. Anything else is the same `not_found`.
pub(super) async fn named_project(db: &mut PgConnection, named: &str) -> Result<String> {
    let found: Vec<(String, bool)> = sqlx::query_as(
        "SELECT project_id, project_id = $1 FROM projects
          WHERE project_id = $1 OR (lower(name) = lower($1) AND archived_at IS NULL) ORDER BY 2 DESC",
    )
    .bind(named)
    .fetch_all(db)
    .await?;
    match &found[..] {
        [(project, _)] | [(project, true), ..] => Ok(project.clone()),
        [] => Err(Refusal::new(
            Why::NotFound,
            format!("You aren't a member of a project “{named}”."),
        )
        .into()),
        _ => Err(Refusal::new(
            Why::Validation,
            format!(
                "You have {} projects “{named}”. Name one by its ID.",
                found.len()
            ),
        )
        .into()),
    }
}

/// A project of mine that the words name. Without a project folder they were saved for me alone.
async fn names_project(db: &mut PgConnection, answer: &str) -> Result<Option<String>> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM projects WHERE archived_at IS NULL AND length(name) >= 3 AND position(lower(name) IN lower($1)) > 0
          ORDER BY length(name) DESC, name",
    )
    .bind(answer)
    .fetch_all(db)
    .await?;
    let whole = |name: &String| {
        let (text, name) = (answer.to_lowercase(), name.to_lowercase());
        text.match_indices(&name).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + name.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    };
    Ok(names.into_iter().find(whole))
}

/// An agent replaces a person's rule with the same rule for a changed file. The database looks at the check again.
async fn carries_on(
    db: &mut PgConnection,
    who: &Asker,
    code: &str,
    save: &Save,
    goes: &Goes,
) -> Result<Option<String>> {
    let code = real_code(db, code).await?;
    let old = known(db, &code).await?;
    // `cairn` tested the new check. On the default branch the file must be committed too, else everybody
    // would lose the rule for a change that only this checkout has.
    let holds =
        !save.check.is_empty() && (save.held_commit.is_some() || who.at.side_branch().is_some());
    let fits = old.rule
        && !old.stop
        && !save.stop
        && old.checked == Checked::Broken
        && old.space == goes.space;
    Ok((fits && holds).then_some(old.code))
}

/// The same words again: the code that holds them, with what this save knows and the old one didn't.
async fn same_words(
    db: &mut PgConnection,
    who: &Asker,
    save: &Save,
    goes: &Goes,
) -> Result<Option<Saved>> {
    let Some(code) = sqlx::query_scalar::<_, String>(
        "SELECT code FROM items WHERE space_id = $1 AND only_project IS NOT DISTINCT FROM $2 AND answer_hash = $3
            AND state IN ('current', 'waiting') ORDER BY old_id IS NOT NULL, counts_from DESC LIMIT 1",
    )
    .bind(&goes.space)
    .bind(&goes.only_project)
    .bind(save.answer_hash())
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(None);
    };
    let mut memory = known(db, &code).await?;
    if memory.reason == Some(Reason::Automated) && who.at.origin != Origin::Automation {
        change(db, &code, State::Current, None).await?;
        memory.state = State::Current;
        memory.reason = None;
    }
    if memory.checked == Checked::Never && !has_checks(db, &code).await? {
        add_checks(db, &code, &save.check, save.held_commit.as_deref()).await?;
    }
    add_asks(db, &code, &save.asks).await?;
    Ok(Some(Saved {
        files: file::same(db, who, &code, &save.files).await?,
        code,
        state: Some(memory.state),
        reason: memory.reason,
        same: true,
        ..Saved::default()
    }))
}

async fn has_checks(db: &mut PgConnection, code: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM item_checks WHERE code = $1)")
            .bind(code)
            .fetch_one(db)
            .await?,
    )
}

async fn add_checks(
    db: &mut PgConnection,
    code: &str,
    checks: &[cairn_core::v2::Check],
    commit: Option<&str>,
) -> Result<()> {
    for (n, check) in checks.iter().enumerate() {
        sqlx::query(
            "INSERT INTO item_checks (code, n, path, has, held_commit, last_result, last_at)
             VALUES ($1, $2, $3, $4, $5, 'holds', now())",
        )
        .bind(code)
        .bind(n as i16 + 1)
        .bind(&check.path)
        .bind(&check.has)
        .bind(commit)
        .execute(&mut *db)
        .await
        .map_err(refused)?;
    }
    Ok(())
}

/// The files, commands, errors and symbols it names.
async fn add_names(db: &mut PgConnection, code: &str, save: &Save) -> Result<()> {
    use cairn_core::capture::WorkContext;
    let context = WorkContext {
        files: save.check.iter().map(|check| check.path.clone()).collect(),
        commands: save.instead_of.clone(),
        ..WorkContext::default()
    };
    let texts = [
        save.answer.as_str(),
        save.topic.as_str(),
        save.more.as_str(),
    ];
    let found = cairn_core::process::entities::derive_with_evidence(&texts, &save.proof, &context);
    let (kinds, names): (Vec<_>, Vec<_>) = found
        .iter()
        .map(|entity| (entity.kind.as_str().to_owned(), entity.name.clone()))
        // Names such as DATABASE_URL, as an error line has them. A path is a file, and only members see those.
        .chain(
            cairn_core::v2::nearest::names(&format!("{} {}", save.answer, save.topic))
                .into_iter()
                .filter(|name| !name.contains(['/', '.', ' ']))
                .map(|name| ("name".to_owned(), name)),
        )
        .unzip();
    sqlx::query(
        "INSERT INTO item_names (code, kind, name) SELECT $1, k, n FROM unnest($2::text[], $3::text[]) x (k, n) ON CONFLICT DO NOTHING",
    )
    .bind(code)
    .bind(kinds)
    .bind(names)
    .execute(db)
    .await
    .map_err(refused)?;
    Ok(())
}

/// Search words that it doesn't have yet, as many as fit.
async fn add_asks(db: &mut PgConnection, code: &str, asks: &[String]) -> Result<()> {
    for ask in asks {
        sqlx::query(
            "INSERT INTO item_asks (code, kind, ask) SELECT $1, 'saved', $2
              WHERE (SELECT count(*) FROM item_asks WHERE code = $1 AND kind = 'saved') < 3
                AND NOT EXISTS (SELECT 1 FROM item_asks WHERE code = $1 AND lower(ask) = lower($2))",
        )
        .bind(code)
        .bind(ask)
        .execute(&mut *db)
        .await
        .map_err(refused)?;
    }
    Ok(())
}

/// A subject that nobody named before gets its shelf now.
async fn known_subject(db: &mut PgConnection, who: &Asker, subject: &str) -> Result<String> {
    let subject = cairn_core::v2::stack::one_name(subject);
    // A package of this project isn't the public one of the same name.
    let own = format!("{}{subject}", cairn_core::v2::stack::OWN);
    let is_own: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project_stack WHERE project_id = $1 AND subject = $2)",
    )
    .bind(&who.at.project)
    .bind(&own)
    .fetch_one(&mut *db)
    .await?;
    if is_own {
        return Ok(own);
    }
    let shelf = cairn_core::v2::shelf::of(subject, who.at.place.is_some());
    sqlx::query("INSERT INTO subjects (subject, shelf) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(subject)
        .bind(shelf.as_str())
        .execute(db)
        .await?;
    Ok(subject.to_owned())
}

/// Why a general lesson stays at home: what it holds, or a private name in it.
async fn keeps_it_here(db: &mut PgConnection, save: &Save) -> Result<Option<String>> {
    if let Some(why) = save.keeps_it_here() {
        return Ok(Some(why.into()));
    }
    let names: Vec<String> = sqlx::query_scalar("SELECT private_names()")
        .fetch_all(db)
        .await?;
    Ok(cairn_core::v2::shelf::private_word(
        &save.answer,
        &save.asks,
        &names,
    ))
}

/// The code of a memory that this person may read. An ID of an older server leads to it too, also the one
/// that the way back gave it.
pub(super) async fn real_code(db: &mut PgConnection, named: &str) -> Result<String> {
    let named = named
        .strip_prefix(cairn_core::v2::older::PREFIX)
        .unwrap_or(named);
    let found: Option<String> =
        sqlx::query_scalar("SELECT code FROM items WHERE code = $1 OR old_id = $1")
            .bind(named)
            .fetch_optional(db)
            .await?;
    found.ok_or_else(|| Refusal::not_found(named).into())
}

/// What the rules for changes need to know of a memory. Locks it when this person may change it.
pub(super) async fn known(db: &mut PgConnection, code: &str) -> Result<Known> {
    sqlx::query("SELECT 1 FROM items WHERE code = $1 FOR UPDATE")
        .bind(code)
        .execute(&mut *db)
        .await?;
    let row = sqlx::query(
        "SELECT i.code, i.state, i.state_reason, i.replaced_by, i.rule, i.stop, i.said_by IS NOT NULL OR i.rule AS by_person,
                i.heard_from = 'outside' AS outside, i.space_id, s.kind, (extract(epoch FROM i.counts_from) * 1e6)::bigint AS since,
                (SELECT CASE WHEN count(*) = 0 OR count(c.last_result) < count(*) THEN 'never'
                             WHEN bool_or(c.last_result = 'broken') THEN 'broken'
                             WHEN bool_and(c.last_result = 'holds') THEN 'holds' ELSE 'never' END
                   FROM item_checks c WHERE c.code = i.code) AS checked
           FROM items i LEFT JOIN spaces s USING (space_id) WHERE i.code = $1",
    )
    .bind(code)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| StoreError::Refused(Refusal::not_found(code)))?;
    Ok(Known {
        code: row.get("code"),
        state: State::parse(row.get("state")).expect("a state of the table"),
        reason: row
            .get::<Option<&str>, _>("state_reason")
            .and_then(Reason::parse),
        replaced_by: row.get("replaced_by"),
        rule: row.get("rule"),
        stop: row.get("stop"),
        by_person: row.get("by_person"),
        outside: row.get("outside"),
        space: row.get("space_id"),
        width: match row.get::<Option<&str>, _>("kind") {
            Some("project") => 2,
            Some("team") => 3,
            Some("library") => 4,
            _ => 1,
        },
        checked: match row.get("checked") {
            "broken" => Checked::Broken,
            "holds" => Checked::Holds,
            _ => Checked::Never,
        },
        since: row.get("since"),
    })
}

/// A memory that may be read and not changed belongs to somebody else: the library's, or words in another chat.
pub(super) async fn change(
    db: &mut PgConnection,
    code: &str,
    to: State,
    reason: Option<Reason>,
) -> Result<()> {
    let done = sqlx::query(
        "UPDATE items SET state = $2, state_reason = $3, counts_to = CASE WHEN $2 = 'retired' THEN now() END WHERE code = $1",
    )
    .bind(code)
    .bind(to.as_str())
    .bind(reason.map(Reason::as_str))
    .execute(db)
    .await
    .map_err(refused)?;
    was_mine(done.rows_affected())
}

fn was_mine(rows: u64) -> Result<()> {
    if rows == 1 {
        Ok(())
    } else {
        Err(Refusal::new(
            Why::Forbidden,
            "You may read this memory and not change it.",
        )
        .into())
    }
}

/// The old one leads to the new one from now on.
pub(super) async fn lead_to(db: &mut PgConnection, old: &str, new: &str) -> Result<()> {
    let done = sqlx::query(
        "UPDATE items SET state = 'replaced', state_reason = NULL, replaced_by = $2, counts_to = now() WHERE code = $1",
    )
    .bind(old)
    .bind(new)
    .execute(&mut *db)
    .await
    .map_err(refused)?;
    was_mine(done.rows_affected())
}

async fn replace(
    db: &mut PgConnection,
    who: &Asker,
    new: &str,
    old: &str,
    voice: Voice,
) -> Result<Replaced> {
    let (first, second) = if new < old { (new, old) } else { (old, new) };
    let (first, second) = (known(db, first).await?, known(db, second).await?);
    let (new, old) = if first.code == new {
        (first, second)
    } else {
        (second, first)
    };
    let mut answer = Replaced {
        code: old.code.clone(),
        now: true,
        on_branch: None,
    };
    match settle::replace(&new, &old, voice)? {
        Replace::Nothing => return Ok(answer),
        Replace::Waits => {
            change(db, &new.code, State::Waiting, Some(Reason::NeedsPerson)).await?;
            pair(db, who, &old.code, &new.code, None, SAID).await?;
            answer.now = false;
            return Ok(answer);
        }
        Replace::Now => {}
    }
    if new.state != State::Current {
        change(db, &new.code, State::Current, None).await?;
    }
    if let Some(branch) = who.at.side_branch() {
        sqlx::query("UPDATE items SET replaces_code = $2, on_branch = $3 WHERE code = $1")
            .bind(&new.code)
            .bind(&old.code)
            .bind(branch)
            .execute(&mut *db)
            .await
            .map_err(refused)?;
        answer.on_branch = Some(branch.to_owned());
    } else {
        lead_to(db, &old.code, &new.code).await?;
    }
    pair(db, who, &old.code, &new.code, Some(Choice::Replaces), SAID).await?;
    Ok(answer)
}

/// Writes down that two were compared, and how it ended. Without a choice the pair is open.
pub(super) async fn pair(
    db: &mut PgConnection,
    who: &Asker,
    older: &str,
    newer: &str,
    choice: Option<Choice>,
    sign: &str,
) -> Result<()> {
    let settled = choice.is_some_and(|choice| choice != Choice::Unsure);
    sqlx::query(
        "INSERT INTO pairs (pair_id, older, newer, signs, state, choice, settled_by, settled_at)
         VALUES ($1, $2, $3, ARRAY[$7], $4, $5, $6, CASE WHEN $6 IS NOT NULL THEN now() END)
         ON CONFLICT (least(older, newer), greatest(older, newer))
         DO UPDATE SET state = excluded.state, choice = excluded.choice, settled_by = excluded.settled_by, settled_at = excluded.settled_at",
    )
    .bind(cairn_core::id::new_id("pair"))
    .bind(older)
    .bind(newer)
    .bind(if settled { "settled" } else { "open" })
    .bind(choice.map(Choice::as_str))
    .bind(settled.then_some(&who.account))
    .bind(sign)
    .execute(db)
    .await
    .map_err(refused)?;
    Ok(())
}

async fn only_open_pair(db: &mut PgConnection, code: &str) -> Result<String> {
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT CASE older WHEN $1 THEN newer ELSE older END FROM pairs WHERE state = 'open' AND $1 IN (older, newer)",
    )
    .bind(code)
    .fetch_all(db)
    .await?;
    match <[String; 1]>::try_from(others) {
        Ok([other]) => Ok(other),
        Err(others) => Err(Refusal::new(
            Why::Validation,
            format!(
                "{code} has {} open pairs. Name the other memory in `other`.",
                others.len()
            ),
        )
        .into()),
    }
}

async fn settle_one(
    db: &mut PgConnection,
    who: &Asker,
    code: &str,
    settle: &Settle,
    voice: Voice,
) -> Result<Settled> {
    let memory = known(db, code).await?;
    let mut nothing_changed = match settle::one(settle.choice, &memory, voice)? {
        Change::Nothing => true,
        Change::To(state, reason) => {
            change(db, code, state, reason).await?;
            false
        }
    };
    if settle.choice == Choice::Right {
        // Its reasons were looked at, so they hold again for it.
        let looked =
            sqlx::query("UPDATE item_rests SET looked_at = clock_timestamp() WHERE code = $1")
                .bind(code)
                .execute(&mut *db)
                .await?;
        nothing_changed &= looked.rows_affected() == 0;
        // A memory of an older server loses the mark with its date.
        let confirmed: bool = sqlx::query_scalar("SELECT still_right($1)")
            .bind(code)
            .fetch_one(&mut *db)
            .await?;
        nothing_changed &= !confirmed;
        // Said on the default branch, an answer of a side branch counts for everyone.
        if who.at.branch.is_some() && who.at.side_branch().is_none() {
            super::checked::merged(db, code).await?;
        }
    }
    if !settle.check.is_empty() {
        nothing_changed = false;
        later_checks(db, code, settle).await?;
    }
    if let Some(role) = &settle.for_role {
        nothing_changed = false;
        change_role(db, &memory, settle.choice, role, voice).await?;
    }
    if settle.choice == Choice::Wrong && who.at.private() && !nothing_changed {
        super::days::count(db, &who.account, "said_wrong").await?;
    }
    Ok(Settled {
        memories: vec![stands(db, code).await?],
        nothing_changed,
        ..Settled::default()
    })
}

/// A check for a memory that has none. It held in the checkout of this agent a moment ago.
async fn later_checks(db: &mut PgConnection, code: &str, settle: &Settle) -> Result<()> {
    if settle.choice != Choice::Right {
        return Err(
            Refusal::new(Why::Validation, "A `check` comes with the choice `right`.").into(),
        );
    }
    if settle.check.len() > cairn_core::v2::memory::MAX_CHECKS {
        return Err(Refusal::new(Why::TooLong, "`check` holds at most 3.").into());
    }
    let in_project: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM items JOIN spaces USING (space_id) WHERE code = $1 AND kind IN ('project', 'team'))",
    )
    .bind(code)
    .fetch_one(&mut *db)
    .await?;
    if !in_project || has_checks(db, code).await? {
        return Err(Refusal::new(
            Why::Validation,
            "A check can be added to a memory of a project that has none. Else save a new answer with `replaces`.",
        )
        .into());
    }
    let checks = settle
        .check
        .iter()
        .cloned()
        .map(cairn_core::v2::Check::checked);
    let checks = checks.collect::<std::result::Result<Vec<_>, _>>()?;
    add_checks(db, code, &checks, settle.held_commit.as_deref()).await?;
    proven(db, code).await
}

/// A line of a real file is more certain than where the words came from. Words of another speaker stay theirs.
async fn proven(db: &mut PgConnection, code: &str) -> Result<()> {
    sqlx::query("UPDATE items SET heard_from = 'work' WHERE code = $1 AND heard_from = 'outside' AND other_speaker IS NULL")
        .bind(code)
        .execute(db)
        .await
        .map_err(refused)?;
    Ok(())
}

async fn change_role(
    db: &mut PgConnection,
    memory: &Known,
    choice: Choice,
    role: &str,
    voice: Voice,
) -> Result<()> {
    if choice != Choice::Right || !memory.rule {
        return Err(Refusal::new(
            Why::Validation,
            "`for` comes with the choice `right`, and only for a rule.",
        )
        .into());
    }
    if !matches!(voice, Voice::App | Voice::Said) {
        return Err(Refusal::new(
            Why::NeedsPerson,
            "Only a person says who a rule is for. Put their exact words into `said`.",
        )
        .into());
    }
    let role = match role.trim() {
        "" | "everybody" => None,
        role => Some(cairn_core::v2::memory::role(role)?),
    };
    let done = sqlx::query("UPDATE items SET for_role = $2 WHERE code = $1")
        .bind(&memory.code)
        .bind(role)
        .execute(db)
        .await
        .map_err(refused)?;
    was_mine(done.rows_affected())
}

async fn settle_two(
    db: &mut PgConnection,
    who: &Asker,
    code: &str,
    other: &str,
    settle: &Settle,
    voice: Voice,
) -> Result<Settled> {
    if code == other {
        return Err(Refusal::new(Why::Validation, "Name two different memories.").into());
    }
    let mut answer = Settled::default();
    match settle.choice {
        Choice::Replaces => {
            let done = replace(db, who, code, other, voice).await?;
            answer.waits = !done.now;
            answer.on_branch = done.on_branch;
        }
        Choice::Same => {
            let (new, old) = (known(db, code).await?, known(db, other).await?);
            match settle::same(&new, &old, voice)? {
                None => answer.nothing_changed = true,
                Some((stays, leads)) => {
                    lead_to(db, &leads.code, &stays.code).await?;
                    if stays.state == State::Waiting && leads.state == State::Current {
                        change(db, &stays.code, State::Current, None).await?;
                    }
                    pair(db, who, other, code, Some(Choice::Same), SAID).await?;
                }
            }
        }
        Choice::Both => {
            both(db, who, code, other, settle.except.as_deref(), voice).await?;
        }
        _ => {
            let new = known(db, code).await?;
            if new.state == State::Current && !new.by_person {
                change(db, code, State::Waiting, Some(Reason::Unsure)).await?;
            }
            pair(db, who, other, code, Some(Choice::Unsure), SAID).await?;
        }
    }
    answer.memories = vec![stands(db, code).await?, stands(db, other).await?];
    Ok(answer)
}

/// Each is right in its own case. An exception and its main memory always come together from now on.
async fn both(
    db: &mut PgConnection,
    who: &Asker,
    code: &str,
    other: &str,
    except: Option<&str>,
    voice: Voice,
) -> Result<()> {
    for one in [code, other] {
        let memory = known(db, one).await?;
        match settle::one(Choice::Right, &memory, voice) {
            Ok(Change::To(state, reason)) => change(db, one, state, reason).await?,
            // A person's words stand against it, so it goes on waiting.
            Ok(Change::Nothing) => {}
            Err(refusal) => return Err(refusal.into()),
        }
    }
    if let Some(except) = except {
        let except = real_code(db, except).await?;
        let main = if except == code {
            other
        } else if except == other {
            code
        } else {
            return Err(Refusal::new(Why::Validation, "`except` names one of the two.").into());
        };
        rest_on(db, &except, main, "except").await?;
    }
    pair(db, who, other, code, Some(Choice::Both), SAID).await
}

/// `code` rests on `on`: because of it, or as its exception.
pub(super) async fn rest_on(db: &mut PgConnection, code: &str, on: &str, kind: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO item_rests (code, on_code, kind) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(code)
    .bind(on)
    .bind(kind)
    .execute(db)
    .await
    .map_err(refused)?;
    Ok(())
}

async fn stands(db: &mut PgConnection, code: &str) -> Result<Stands> {
    let (state, replaced_by): (String, Option<String>) =
        sqlx::query_as("SELECT state, replaced_by FROM items WHERE code = $1")
            .bind(code)
            .fetch_one(db)
            .await?;
    Ok(Stands {
        code: code.to_owned(),
        state: State::parse(&state).expect("a state of the table"),
        replaced_by,
    })
}

pub(super) const NEAR: &str = concat!(
    "code, answer, topic, said_by IS NOT NULL AS said_by_person, ",
    epoch!("created_at"),
    " AS at"
);

pub(super) fn near(row: &sqlx::postgres::PgRow) -> Near {
    Near {
        code: row.get("code"),
        answer: row.get("answer"),
        topic: row.get("topic"),
        said_by_person: row.get("said_by_person"),
        at: row.get("at"),
    }
}

/// Everything about one memory that this person may read.
async fn read(db: &mut PgConnection, code: &str) -> Result<Memory> {
    let row = sqlx::query(&format!(
        "SELECT i.*, s.kind AS space_kind, s.project_id, coalesce(p.name, t.name) AS space_name, i.until::text AS until_day, {} AS at,
                EXISTS (SELECT 1 FROM near_items n WHERE n.code = i.code) AS near
           FROM (SELECT code, old_id, space_id, rule, stop, answer, topic, more, instead_of, proof, said, said_by, for_role, heard_from,
                        about, about_version, general, state, state_reason, replaced_by, replaces_code, on_branch, until, saved_by,
                        agent, created_at FROM items WHERE code = $1) i
           LEFT JOIN spaces s USING (space_id) LEFT JOIN projects p USING (project_id) LEFT JOIN teams t ON t.team_id = s.team_id",
        epoch!("i.created_at")
    ))
    .bind(code)
    .fetch_one(&mut *db)
    .await?;
    let space: Option<String> = row.get("space_kind");
    let is_near: bool = row.get("near");
    let checks = sqlx::query(&format!(
        "SELECT n, path, has, was_at, held_commit, last_result, {} AS last_at FROM item_checks WHERE code = $1 ORDER BY n",
        epoch!("last_at")
    ))
    .bind(code)
    .fetch_all(&mut *db)
    .await?;
    let history = sqlx::query(&format!(
        "SELECT from_state, to_state, reason, person_id, {} AS at FROM item_log WHERE code = $1 ORDER BY log_id",
        epoch!("at")
    ))
    .bind(code)
    .fetch_all(&mut *db)
    .await?;
    let list = async |db: &mut PgConnection, which: &str| -> Result<Vec<Near>> {
        let rows = sqlx::query(&format!(
            "SELECT {NEAR} FROM items WHERE {which} ORDER BY created_at, code"
        ))
        .bind(code)
        .fetch_all(db)
        .await?;
        Ok(rows.iter().map(near).collect())
    };
    let replaced = list(db, "replaced_by = $1").await?;
    let replaced_by = list(db, "code = (SELECT replaced_by FROM items WHERE code = $1)")
        .await?
        .pop();
    let open_pairs = list(
        db,
        "code IN (SELECT CASE older WHEN $1 THEN newer ELSE older END FROM pairs WHERE state = 'open' AND $1 IN (older, newer))",
    )
    .await?;
    Ok(Memory {
        code: row.get("code"),
        answer: row.get("answer"),
        topic: row.get("topic"),
        more: row.get("more"),
        state: State::parse(row.get("state")).expect("a state of the table"),
        reason: row
            .get::<Option<&str>, _>("state_reason")
            .and_then(Reason::parse),
        rule: row.get("rule"),
        stop: row.get("stop"),
        for_role: row.get("for_role"),
        said: row.get("said"),
        said_by_person: row.get::<Option<String>, _>("said_by").is_some(),
        heard_from: row.get("heard_from"),
        instead_of: row.get("instead_of"),
        proof: row.get("proof"),
        checks: checks
            .iter()
            .map(|check| CheckShown {
                n: check.get("n"),
                path: check.get("path"),
                has: check.get("has"),
                was_at: check.get("was_at"),
                held_commit: check.get("held_commit"),
                last_result: check.get("last_result"),
                last_at: check.get("last_at"),
            })
            .collect(),
        until: row.get("until_day"),
        about: row.get("about"),
        about_version: row.get("about_version"),
        general: row.get("general"),
        space_name: row.get("space_name"),
        project_id: row.get("project_id"),
        saved_by: is_near.then(|| row.get("saved_by")),
        agent: is_near.then(|| row.get("agent")).flatten(),
        // A file that reached a chat of mine is found from everywhere, and then its space isn't readable.
        space: space.unwrap_or_else(|| "chat".into()),
        at: row.get("at"),
        replaced_by,
        replaced,
        replaces: row.get("replaces_code"),
        on_branch: row.get("on_branch"),
        open_pairs,
        because: list(
            db,
            "code IN (SELECT on_code FROM item_rests WHERE code = $1 AND kind = 'because')",
        )
        .await?,
        exceptions: list(
            db,
            "code IN (SELECT code FROM item_rests WHERE on_code = $1 AND kind = 'except')",
        )
        .await?,
        exception_of: list(
            db,
            "code IN (SELECT on_code FROM item_rests WHERE code = $1 AND kind = 'except')",
        )
        .await?
        .pop(),
        shaken: sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT reason, now_is FROM shaken($1) ORDER BY 1",
        )
        .bind(code)
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|(code, now)| Shaken { code, now })
        .collect(),
        history: history
            .iter()
            .map(|step| Step {
                at: step.get("at"),
                from: step.get("from_state"),
                to: step.get("to_state"),
                reason: step.get("reason"),
                person: step.get("person_id"),
            })
            .collect(),
        old_id: row.get("old_id"),
        files: file::of_one(db, code).await?,
    })
}
