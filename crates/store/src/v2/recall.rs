//! What a session gets by itself. The server picks by space, state and words, and sends each memory with its
//! checks. `cairn` tests them and shows what fits (`cairn_core::v2::recall`).

use super::{Asker, Meaning, V2, days, dress, here, ran, words};
use crate::Result;
use cairn_core::v2::budget;
use cairn_core::v2::ran::Heard;
use cairn_core::v2::recall::{Ask, Done, Item, Left, LeftOut, Moment, Opening, Told};
use cairn_core::v2::{Refusal, Why, command};
use here::Here;
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// How many candidates go to `cairn` for each one that may be shown. A check can break in the checkout.
const SPARE: usize = 4;
/// How many close ones `cairn why` may name.
const CLOSE: usize = 10;

/// Memories in the order in which they fit, and the ones that stay out.
#[derive(Default)]
pub(super) struct Found {
    /// Code, and the command that a warning is for.
    pub codes: Vec<(String, Option<String>)>,
    /// Rules that waited for this command or file.
    pub always: BTreeSet<String>,
    /// Shown earlier. They come again only when their check broke.
    pub seen: BTreeSet<String>,
    pub out: Vec<LeftOut>,
    pub lines: Vec<String>,
    /// A warning comes once this command has run.
    pub warns: bool,
}

impl Found {
    pub(super) fn leave(&mut self, code: &str, why: Left) {
        if self.out.len() < CLOSE && !self.out.iter().any(|left| left.code == code) {
            self.out.push(LeftOut {
                code: code.to_owned(),
                why,
            });
        }
    }
}

/// What this session has seen since its text was last shortened.
#[derive(Default)]
pub(super) struct Shown {
    codes: BTreeSet<String>,
    /// Warnings, by memory and command.
    warned: BTreeSet<(String, String)>,
    /// Bytes of everything after the opening.
    spent: usize,
}

impl V2 {
    pub async fn recall(&self, who: &Asker, ask: &Ask, meaning: Option<&Meaning>) -> Result<Told> {
        let began = Instant::now();
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let here = Here::find(db, who).await?;
        let (most, room) = ask.moment.room();
        let mut told = Told {
            receipt: cairn_core::id::new_id("rc"),
            most,
            room,
            ..Told::default()
        };
        if ask.moment == Moment::Opening {
            opening(db, who, &here, &mut told).await?;
            tx.commit().await?;
            return Ok(told);
        }
        let shown = shown(db, who, ask.since).await?;
        let mut found = match ask.moment {
            Moment::Message => {
                let text = needed(&ask.text, "text")?;
                let mut found = message(db, &here, text, meaning, &shown).await?;
                if let Some(opened) = ask.opened {
                    let new = new_rules(db, &here, opened, &shown).await?;
                    found.codes.retain(|(code, _)| !new.contains(code));
                    found
                        .codes
                        .splice(0..0, new.into_iter().map(|code| (code, None)));
                }
                if at_home(who) {
                    found.lines.extend(names_project(db, &here, text).await?);
                }
                found
            }
            Moment::Mistake => {
                mistake(
                    db,
                    &here,
                    needed(&ask.command, "command")?,
                    ask.before,
                    &shown,
                )
                .await?
            }
            Moment::File => file(db, &here, needed(&ask.file, "file")?, &shown).await?,
            Moment::Failed => {
                let mut found = failed(db, &here, ask, meaning, &shown).await?;
                if at_home(who)
                    && let (Some(project), Some(line), Some(error)) =
                        (&here.project, &ask.command, &ask.error)
                {
                    found
                        .lines
                        .extend(ran::met(db, who, project, line, error).await?);
                }
                told.held = ran::hold_back(db, who, ask, &mut found).await?;
                found
            }
            Moment::Opening | Moment::Search => {
                return Err(Refusal::new(Why::Validation, "A search has its own route.").into());
            }
        };
        // What a session may still get. The end of it is kept for mistakes.
        let kept = match ask.moment {
            Moment::Message | Moment::File => budget::KEPT_FOR_MISTAKES,
            _ => 0,
        };
        told.room = room.min((budget::SESSION - kept).saturating_sub(shown.spent));
        let codes: Vec<String> = found.codes.iter().map(|(code, _)| code.clone()).collect();
        let dressed = dress::items(db, &here, &codes, &mut found.out).await?;
        let mut items: BTreeMap<String, Item> = dressed.into_iter().collect();
        for (code, warned) in &found.codes {
            let Some(mut item) = items.remove(code) else {
                continue;
            };
            // An open pair shows its winner, which may have come by itself, or earlier in this session.
            if told.items.iter().any(|other| other.code == item.code) {
                continue;
            }
            item.always = found.always.contains(code);
            item.command = warned.clone();
            item.seen = found.seen.contains(code)
                || (item.code != *code && shown.codes.contains(&item.code));
            told.items.push(item);
        }
        told.left_out = found.out;
        told.lines = found.lines;
        told.warns = found.warns;
        tx.commit().await?;
        if began.elapsed() > self.in_time {
            return self.too_late(who, ask.moment, told).await;
        }
        Ok(told)
    }

    /// Nobody waits for this answer any more. `cairn why` says so.
    async fn too_late(&self, who: &Asker, moment: Moment, told: Told) -> Result<Told> {
        let late = told.items.into_iter().map(|item| LeftOut {
            code: item.code,
            why: Left::TooLate,
        });
        let done = Done {
            receipt: told.receipt.clone(),
            moment: Some(moment),
            left_out: late.chain(told.left_out).collect(),
            ..Done::default()
        };
        self.recalled(who, &done).await?;
        Ok(Told {
            receipt: told.receipt,
            ..Told::default()
        })
    }

    /// What `cairn` showed and what it left out. Kept for 7 days, and the same receipt twice counts once.
    pub async fn recalled(&self, who: &Asker, done: &Done) -> Result<Heard> {
        let mut tx = self.ask(who).await?;
        let heard = match &done.ran {
            Some(ran) => {
                let here = Here::find(&mut tx, who).await?;
                ran::note(&mut tx, who, &here, ran).await?
            }
            None => Heard::default(),
        };
        shown_now(&mut tx, who, done).await?;
        tx.commit().await?;
        Ok(heard)
    }
}

async fn shown_now(db: &mut PgConnection, who: &Asker, done: &Done) -> Result<()> {
    let Some(moment) = done.moment else {
        return Ok(());
    };
    let query = done.query.as_ref().filter(|_| moment == Moment::Search);
    let query: Option<String> = query.map(|query| query.chars().take(300).collect());
    let wrong = done.receipt.is_empty()
        || done.receipt.len() > 64
        || done.shown.len() > 400
        || done.left_out.len() > 400;
    if wrong || who.at.session.is_none() {
        return Ok(());
    }
    let (mut codes, mut shown, mut why, mut commands, mut moments) =
        (vec![], vec![], vec![], vec![], vec![]);
    for it in &done.shown {
        codes.push(it.code.as_str());
        shown.push(true);
        why.push(None);
        commands.push(it.command.as_deref().or(query.as_deref()));
        moments.push(
            if it.command.is_some() {
                Moment::Mistake
            } else {
                moment
            }
            .as_str(),
        );
    }
    for left in done.left_out.iter().take(if moment == Moment::Opening {
        usize::MAX
    } else {
        2 * CLOSE
    }) {
        if !codes.contains(&left.code.as_str()) {
            codes.push(&left.code);
            shown.push(false);
            why.push(Some(left.why.as_str()));
            commands.push(None);
            moments.push(moment.as_str());
        }
    }
    // A code that this person can't read is left out, whatever the request says.
    let new: Vec<(String, bool)> = sqlx::query_as(
            "INSERT INTO deliveries (receipt, person_id, session_id, code, moment, shown, reason, command)
             SELECT $1, $2, ctx('session'), x.code, x.moment, x.shown, x.why, x.command
               FROM unnest($3::text[], $4::bool[], $5::text[], $6::text[], $7::text[]) x (code, shown, why, command, moment)
               JOIN items USING (code) ON CONFLICT DO NOTHING RETURNING moment, shown",
        )
        .bind(&done.receipt)
        .bind(&who.account)
        .bind(&codes)
        .bind(&shown)
        .bind(&why)
        .bind(&commands)
        .bind(&moments)
        .fetch_all(&mut *db)
        .await?;
    if who.at.private() {
        let warned = new
            .iter()
            .filter(|(moment, shown)| *shown && moment == "mistake")
            .count();
        let shown = new.iter().filter(|(_, shown)| *shown).count();
        // A mistake counts as avoided until the same command runs again.
        let counts = [("shown", shown), ("warned", warned), ("avoided", warned)];
        days::add(db, &who.account, &counts).await?;
    }
    Ok(())
}

fn needed<'a>(text: &'a Option<String>, name: &str) -> Result<&'a str> {
    let text = text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    Ok(text.ok_or_else(|| Refusal::new(Why::Validation, format!("This moment needs `{name}`.")))?)
}

/// What was shown in the second in which the text was shortened counts as lost. Twice is better than never.
pub(super) fn after(since: Option<i64>) -> f64 {
    since.map_or(0.0, |since| since as f64 + 1.0)
}

async fn shown(db: &mut PgConnection, who: &Asker, since: Option<i64>) -> Result<Shown> {
    let rows: Vec<(String, String, Option<String>, i32)> = sqlx::query_as(
        "SELECT d.code, d.moment, d.command, octet_length(i.answer) + 6 FROM deliveries d JOIN items i USING (code)
          WHERE d.person_id = $1 AND d.session_id = ctx('session') AND d.shown AND d.moment <> 'search' AND d.at >= to_timestamp($2)",
    )
    .bind(&who.account)
    .bind(after(since))
    .fetch_all(db)
    .await?;
    let mut shown = Shown {
        codes: BTreeSet::new(),
        warned: BTreeSet::new(),
        spent: 0,
    };
    for (code, moment, command, bytes) in rows {
        if moment != "opening" {
            shown.spent += bytes as usize;
        }
        if let Some(command) = command {
            shown.warned.insert((code.clone(), command));
        }
        shown.codes.insert(code);
    }
    Ok(shown)
}

/// The memory that fits a message best, or nothing. The best sentence decides, not the whole message.
async fn message(
    db: &mut PgConnection,
    here: &Here,
    text: &str,
    meaning: Option<&Meaning>,
    shown: &Shown,
) -> Result<Found> {
    let parts = cairn_core::v2::recall::parts(text);
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let parts = words::words(db, &parts).await?;
    let fits = words::share(db, here, &parts).await?;
    let near = super::meaning::near(db, here, meaning).await?;
    let mut points: BTreeMap<&str, f64> = BTreeMap::new();
    let mut close: Vec<(&str, f64)> = Vec::new();
    for (code, share) in &fits {
        match *share + 1e-9 >= budget::SHARE {
            true => drop(points.insert(code, *share)),
            false => close.push((code, *share)),
        }
    }
    for (code, near) in &near.enough {
        *points.entry(code).or_default() += near;
    }
    let named = words::named(db, here, &parts[0]).await?;
    for code in &named {
        // The shared words still decide which one comes.
        let share = fits.get(code).copied().unwrap_or_default();
        points.entry(code).or_insert(share);
    }
    close.retain(|(code, _)| !points.contains_key(code));
    let mut found = Found::default();
    for code in ranked(&points, &here.newest(db, points.keys().copied()).await?) {
        if shown.codes.contains(&code) {
            found.leave(&code, Left::AlreadyShown);
        } else if found.codes.len() < 1 + SPARE {
            found.codes.push((code, None));
        } else {
            found.leave(&code, Left::NoRoom);
        }
    }
    close.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (code, _) in close.iter().take(CLOSE) {
        found.leave(code, Left::WeakMatch);
    }
    Ok(found)
}

/// Rules that somebody made after this session began. One that waits for a command or file still waits.
async fn new_rules(
    db: &mut PgConnection,
    here: &Here,
    opened: i64,
    shown: &Shown,
) -> Result<Vec<String>> {
    let rules: Vec<(String, Option<String>)> = sqlx::query_as(&format!(
        "SELECT i.code, i.for_role FROM items i WHERE i.rule AND {} AND i.counts_from > to_timestamp($3) AND cardinality(i.instead_of) = 0
            AND NOT EXISTS (SELECT 1 FROM item_checks c WHERE c.code = i.code)
            AND i.session_id IS DISTINCT FROM ctx('session') ORDER BY i.counts_from, i.code LIMIT 5",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(opened as f64)
    .fetch_all(db)
    .await?;
    Ok(rules
        .into_iter()
        .filter(|(code, role)| here.is_for(role.as_deref()) && !shown.codes.contains(code))
        .map(|(code, _)| code)
        .collect())
}

/// Nobody else reads what this session gets.
fn at_home(who: &Asker) -> bool {
    who.at.private()
}

/// A message that names another project of this person. The agent can search there.
async fn names_project(db: &mut PgConnection, here: &Here, text: &str) -> Result<Option<String>> {
    let text = text.to_lowercase();
    let projects: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.project_id, p.name FROM projects p JOIN project_members m USING (project_id)
          WHERE m.person_id = me() AND p.archived_at IS NULL AND p.project_id IS DISTINCT FROM $1 AND position(lower(p.name) IN $2) > 0
          ORDER BY length(p.name) DESC, p.project_id",
    )
    .bind(&here.project)
    .bind(&text)
    .fetch_all(db)
    .await?;
    let named = projects.into_iter().find(|(_, name)| {
        let name = name.to_lowercase();
        name.chars().count() > 2
            && text.match_indices(&name).any(|(at, _)| {
                let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                !letter(text[..at].chars().next_back())
                    && !letter(text[at + name.len()..].chars().next())
            })
    });
    Ok(named.map(|(id, name)| {
        let name = cairn_core::v2::rows::one_line(&name);
        format!("{name} is another project of this person: memory_search with projects [\"{id}\"]")
    }))
}

/// The most points first, and of two the newer one.
pub(super) fn ranked(points: &BTreeMap<&str, f64>, since: &BTreeMap<String, i64>) -> Vec<String> {
    let mut codes: Vec<(&str, f64)> = points
        .iter()
        .map(|(code, points)| (*code, *points))
        .collect();
    let when = |code: &str| since.get(code).copied().unwrap_or_default();
    codes.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then(when(b.0).cmp(&when(a.0)))
            .then(a.0.cmp(b.0))
    });
    codes.into_iter().map(|(code, _)| code.to_owned()).collect()
}

/// Memories that warn of a command that runs here. Before it runs, only a rule with `stop` speaks, and
/// `warns` tells if the same question is worth asking afterwards.
async fn mistake(
    db: &mut PgConnection,
    here: &Here,
    line: &str,
    before: bool,
    shown: &Shown,
) -> Result<Found> {
    let commands = command::commands(line);
    /// Code, rule, stop, for whom, and the commands it warns of.
    type Warning = (String, bool, bool, Option<String>, Vec<String>);
    let rows: Vec<Warning> = sqlx::query_as(&format!(
        "SELECT i.code, i.rule, i.stop, i.for_role, i.instead_of FROM items i WHERE {} AND cardinality(i.instead_of) > 0
            AND EXISTS (SELECT 1 FROM unnest(i.instead_of) bad, unnest($3::text[]) ran WHERE ran = bad OR starts_with(ran, bad || ' '))
          ORDER BY i.rule DESC, i.counts_from DESC, i.code",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(&commands)
    .fetch_all(&mut *db)
    .await?;
    let mut found = Found::default();
    for (code, rule, stop, role, instead_of) in rows {
        if !here.is_for(role.as_deref()) {
            continue;
        }
        let Some(bad) = instead_of
            .into_iter()
            .find(|bad| commands.iter().any(|ran| command::starts_with(ran, bad)))
        else {
            continue;
        };
        // A stop blocks every time. Everything else warns once for each command, also when it stood in the opening.
        if !(stop && before) && shown.warned.contains(&(code.clone(), bad.clone())) {
            found.leave(&code, Left::AlreadyShown);
            continue;
        }
        let quiet: bool = sqlx::query_scalar("SELECT coalesce(is_quiet($1, $2), false)")
            .bind(&code)
            .bind(&bad)
            .fetch_one(&mut *db)
            .await?;
        if quiet {
            found.leave(&code, Left::Quiet);
            continue;
        }
        if before && !stop {
            found.warns = true;
            continue;
        }
        if rule {
            found.always.insert(code.clone());
        }
        found.codes.push((code, Some(bad)));
    }
    Ok(found)
}

/// What belongs to this file: a check on it first, then its path or name in the text.
async fn file(db: &mut PgConnection, here: &Here, path: &str, shown: &Shown) -> Result<Found> {
    let rows: Vec<(String, bool, Option<String>, bool)> = sqlx::query_as(&format!(
        "SELECT i.code, i.rule, i.for_role, c.code IS NOT NULL FROM items i
           LEFT JOIN LATERAL (SELECT code FROM item_checks c WHERE c.code = i.code AND ($3 = c.path OR $3 = ANY (c.was_at)) LIMIT 1) c ON true
          WHERE {} AND (c.code IS NOT NULL OR EXISTS (SELECT 1 FROM item_names n WHERE n.code = i.code AND n.kind = 'file'
                          AND (n.name = lower($3) OR n.name = $3 OR (position('/' IN n.name) > 0 AND right(lower($3), length(n.name) + 1) = '/' || lower(n.name)))))
          ORDER BY c.code IS NULL, i.counts_from DESC, i.code",
        // Another session may have seen the break first. The question is for the one who opens the file.
        Here::COUNTS.replace("i.state = 'current'", "(i.state = 'current' OR (i.state = 'disputed' AND i.state_reason = 'check' AND c.code IS NOT NULL))")
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(path)
    .fetch_all(db)
    .await?;
    let mut found = Found::default();
    for (code, rule, role, checks_it) in rows {
        if !here.is_for(role.as_deref()) {
            continue;
        }
        if shown.codes.contains(&code) {
            // It may be old by now, and then the one who opened the file is the one to correct it.
            if checks_it && found.codes.len() < 1 + SPARE {
                found.seen.insert(code.clone());
                found.codes.push((code, None));
            } else {
                found.leave(&code, Left::AlreadyShown);
            }
            continue;
        }
        if rule && checks_it {
            found.always.insert(code.clone());
        } else if found.codes.len() > SPARE {
            found.leave(&code, Left::NoRoom);
            continue;
        }
        found.codes.push((code, None));
    }
    Ok(found)
}

/// What fits a failed command: a warning of it, a name from its error, or the command with three words of it.
async fn failed(
    db: &mut PgConnection,
    here: &Here,
    ask: &Ask,
    meaning: Option<&Meaning>,
    shown: &Shown,
) -> Result<Found> {
    let line = needed(&ask.command, "command")?;
    let mut found = mistake(db, here, line, false, shown).await?;
    // At most one warning that isn't a rule.
    let mut lessons = 0;
    let always = found.always.clone();
    found.codes.retain(|(code, _)| {
        always.contains(code) || {
            lessons += 1;
            lessons == 1
        }
    });
    let Some(error) = ask
        .error
        .as_ref()
        .map(|error| error.line.trim())
        .filter(|line| !line.is_empty())
    else {
        return Ok(found);
    };
    let commands = command::commands(line);
    let heads: Vec<String> = commands
        .iter()
        .flat_map(|command| command_heads(command))
        .collect();
    let names: Vec<String> = cairn_core::v2::nearest::names(error).into_iter().collect();
    let rows = sqlx::query(&format!(
        "SELECT i.code, i.for_role,
                (SELECT count(DISTINCT n.name) FROM item_names n WHERE n.code = i.code AND lower(n.name) = ANY($3)) AS named,
                EXISTS (SELECT 1 FROM item_names n WHERE n.code = i.code AND n.kind = 'command'
                          AND array_to_string((string_to_array(lower(n.name), ' '))[1:2], ' ') = ANY($4))
                  OR EXISTS (SELECT 1 FROM unnest(i.instead_of) bad WHERE lower(bad) = ANY($4)) AS same_command
           FROM items i WHERE {}",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(&names)
    .bind(&heads)
    .fetch_all(&mut *db)
    .await?;
    let asked = words::words(db, &[error]).await?.remove(0);
    let hits = words::hits_here(db, here, &asked).await?;
    let near = super::meaning::near(db, here, meaning).await?;
    let (mut by_name, mut by_word): (BTreeMap<String, f64>, BTreeMap<String, f64>) =
        Default::default();
    let mut close = Vec::new();
    for row in &rows {
        let code: String = row.get("code");
        if !here.is_for(row.get::<Option<&str>, _>("for_role")) {
            continue;
        }
        let (named, same): (i64, bool) = (row.get("named"), row.get("same_command"));
        let shared = hits
            .by_code
            .get(&code)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let weight: f64 = shared.iter().map(|word| hits.rarity(*word)).sum();
        if named > 0 {
            by_name.insert(code.clone(), named as f64);
        }
        if named > 0 || (same && shared.len() >= budget::ERROR_WORDS) {
            by_word.insert(code, weight);
        } else if shared.len() >= budget::SHARED_WORDS {
            close.push((code, weight));
        }
    }
    let mut lists = vec![order(&by_name), order(&by_word)];
    if !near.enough.is_empty() {
        lists.push(near.enough.iter().map(|(code, _)| code.clone()).collect());
    }
    let joined = words::join(&lists);
    let points: BTreeMap<&str, f64> = joined
        .iter()
        .map(|(code, points)| (code.as_str(), *points))
        .collect();
    for code in ranked(&points, &here.newest(db, points.keys().copied()).await?) {
        if found.codes.iter().any(|(known, _)| *known == code) {
            continue;
        }
        if shown.codes.contains(&code) {
            found.leave(&code, Left::AlreadyShown);
        } else if found.codes.len() < 2 + SPARE {
            found.codes.push((code, None));
        } else {
            found.leave(&code, Left::NoRoom);
        }
    }
    close.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (code, _) in close.iter().take(CLOSE) {
        found.leave(code, Left::WeakMatch);
    }
    Ok(found)
}

/// A memory would come at this error, whoever meets it.
pub(super) async fn knows_error(
    db: &mut PgConnection,
    here: &Here,
    line: &str,
    error: &str,
) -> Result<bool> {
    let ask = Ask {
        moment: Moment::Failed,
        text: None,
        command: Some(line.to_owned()),
        before: false,
        file: None,
        error: Some(cairn_core::v2::recall::SeenError {
            name: None,
            command: None,
            line: error.to_owned(),
        }),
        since: None,
        opened: None,
    };
    let found = failed(db, here, &ask, None, &Shown::default()).await?;
    Ok(!found.codes.is_empty())
}

/// `cargo test -p x` is also `cargo test` and `cargo`.
fn command_heads(command: &str) -> Vec<String> {
    let words: Vec<&str> = command.split_whitespace().take(4).collect();
    (1..=words.len())
        .map(|n| words[..n].join(" ").to_lowercase())
        .collect()
}

pub(super) fn order(points: &BTreeMap<String, f64>) -> Vec<String> {
    let points: BTreeMap<&str, f64> = points
        .iter()
        .map(|(code, points)| (code.as_str(), *points))
        .collect();
    ranked(&points, &BTreeMap::new())
}

/// Everything for the start of a session: open work, all rules, and the lessons when they are few.
async fn opening(db: &mut PgConnection, who: &Asker, here: &Here, told: &mut Told) -> Result<()> {
    let mut opening = Opening::default();
    // A rule that somebody doubts is named, so none is missing without a word.
    let rules: Vec<(String, Option<String>, String, bool)> = sqlx::query_as(&format!(
        "SELECT i.code, i.for_role, i.state, cardinality(i.instead_of) > 0 OR EXISTS (SELECT 1 FROM item_checks c WHERE c.code = i.code)
           FROM items i JOIN spaces s USING (space_id) WHERE i.rule AND {}
          ORDER BY CASE s.kind WHEN 'team' THEN 1 WHEN 'chat' THEN 2 WHEN 'project' THEN 2 WHEN 'me' THEN 3 ELSE 4 END, i.counts_from DESC, i.code",
        Here::COUNTS.replace("i.state = 'current'", "i.state IN ('current','disputed')")
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .fetch_all(&mut *db)
    .await?;
    let mut codes = Vec::new();
    for (code, role, state, waits) in rules {
        if !here.is_for(role.as_deref()) {
            opening.for_others += 1;
        } else if state == "disputed" {
            opening.in_doubt.push(code);
        } else if !waits {
            codes.push(code);
        }
    }
    let lessons: Vec<(String, i32)> = sqlx::query_as(&format!(
        "SELECT i.code, octet_length(i.answer) + 6 FROM items i JOIN spaces s USING (space_id)
          WHERE NOT i.rule AND s.kind <> 'library' AND {} ORDER BY i.counts_from DESC, i.code",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .fetch_all(&mut *db)
    .await?;
    let few = lessons
        .iter()
        .map(|(_, bytes)| *bytes as usize)
        .sum::<usize>()
        <= budget::LESSONS;
    if few {
        codes.extend(lessons.iter().map(|(code, _)| code.clone()));
    }
    if !lessons.is_empty() {
        opening.topics = topics(db, here).await?;
    }
    let mut items: BTreeMap<String, Item> = dress::items(db, here, &codes, &mut told.left_out)
        .await?
        .into_iter()
        .collect();
    for code in &codes {
        if let Some(item) = items.remove(code)
            && !told.items.iter().any(|other| other.code == item.code)
        {
            told.items.push(item);
        }
    }
    // Rules whose reason changed aren't shown by themselves, and not missing either.
    let quiet = told
        .left_out
        .iter()
        .filter(|left| left.why == Left::ReasonChanged);
    let rules: BTreeSet<String> =
        sqlx::query_scalar("SELECT code FROM items WHERE rule AND code = ANY($1)")
            .bind(quiet.map(|left| left.code.clone()).collect::<Vec<_>>())
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    opening.in_doubt.extend(rules);
    if let Some(project) = here.project.as_ref().filter(|_| at_home(who)) {
        opening.lines.extend(ran::jobs_line(db, project).await?);
    }
    super::work::opening(db, who, here, &mut opening).await?;
    opening.look = super::checked::looks(db, who, here).await?;
    told.opening = Some(opening);
    Ok(())
}

/// The largest first. `Other` says nothing, so it isn't named.
async fn topics(db: &mut PgConnection, here: &Here) -> Result<Option<String>> {
    let topics: Vec<(String, i64)> = sqlx::query_as(&format!(
        "SELECT min(i.topic), count(*) FROM items i JOIN spaces s USING (space_id) WHERE NOT i.rule AND s.kind <> 'library' AND {}
            AND lower(i.topic) NOT IN ('other', '') GROUP BY lower(i.topic) ORDER BY 2 DESC, 1",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .fetch_all(db)
    .await?;
    let mut line = String::new();
    for (n, (topic, memories)) in topics.iter().enumerate() {
        let next = format!(
            "{}{} {memories}",
            if n == 0 { "" } else { ", " },
            cairn_core::v2::rows::one_line(topic)
        );
        if line.len() + next.len() > budget::TOPICS {
            line.push_str(&format!(", and {} more", topics.len() - n));
            break;
        }
        line.push_str(&next);
    }
    Ok((!line.is_empty()).then_some(line))
}
