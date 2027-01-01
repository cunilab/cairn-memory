//! What an agent sees of a memory: its winner when two disagree, its exceptions, its checks, and what isn't
//! normal about it. What doesn't count here and now stays out, with the reason.

use super::here::Here;
use crate::{Result, epoch};
use cairn_core::v2::recall::{Item, Left, LeftOut, Under, from_before};
use cairn_core::v2::reply::CheckShown;
use cairn_core::v2::rows::mark;
use cairn_core::v2::{Reason, State};
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet};

struct Base {
    answer: String,
    rule: bool,
    stop: bool,
    by_person: bool,
    current: bool,
    state: State,
    reason: Option<Reason>,
    role: Option<String>,
    on_branch: Option<String>,
    /// It counts only on another branch, or something else took its place on this one.
    out: Option<Left>,
    from_before: Option<i64>,
    outside: bool,
    topic: String,
}

/// It has no power, and the agent should know that.
const FROM_OUTSIDE: &str = "from outside";

/// One row for each code that may come by itself, in the order of `codes`. The first is the code that was asked for.
pub(super) async fn items(
    db: &mut PgConnection,
    here: &Here,
    codes: &[String],
    out: &mut Vec<LeftOut>,
) -> Result<Vec<(String, Item)>> {
    let mut all: BTreeMap<String, Base> = BTreeMap::new();
    load(db, here, codes, &mut all).await?;
    let pairs: Vec<(String, String)> =
        sqlx::query_as("SELECT older, newer FROM pairs WHERE state = 'open' AND (older = ANY($1) OR newer = ANY($1)) ORDER BY pair_id")
            .bind(codes)
            .fetch_all(&mut *db)
            .await?;
    let exceptions: Vec<(String, String)> = sqlx::query_as(
        "SELECT r.code, r.on_code FROM item_rests r JOIN items e ON e.code = r.code JOIN items m ON m.code = r.on_code
          WHERE r.kind = 'except' AND e.state = 'current' AND m.state = 'current' AND (r.code = ANY($1) OR r.on_code IN (
                SELECT unnest($1) UNION SELECT on_code FROM item_rests WHERE kind = 'except' AND code = ANY($1)))
          ORDER BY e.counts_from, e.code",
    )
    .bind(codes)
    .fetch_all(&mut *db)
    .await?;
    let more: Vec<String> = pairs
        .iter()
        .chain(&exceptions)
        .flat_map(|(a, b)| [a.clone(), b.clone()])
        .collect();
    load(db, here, &more, &mut all).await?;

    let counts = |code: &str| {
        all.get(code)
            .is_some_and(|base| base.current && base.out.is_none())
    };
    let mut leave = |code: &str, why: Left| {
        if !out.iter().any(|left| left.code == code) {
            out.push(LeftOut {
                code: code.to_owned(),
                why,
            });
        }
    };
    // Each code leads to the one that is shown in its place.
    let mut leads: Vec<(String, String)> = Vec::new();
    let mut marks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for code in codes {
        let Some(base) = all.get(code) else { continue };
        if let Some(why) = base.out {
            leave(code, why);
            continue;
        }
        let mut stands = code.clone();
        if let Some((older, newer)) = pairs
            .iter()
            .find(|(older, newer)| older == code || newer == code)
        {
            // A person's words stay in front of an agent's. Else the newer one comes whole.
            let person_first = all.get(older).is_some_and(|it| it.by_person)
                && !all.get(newer).is_some_and(|it| it.by_person);
            let (first, second, is) = if person_first || !counts(newer) {
                (older, newer, "newer")
            } else {
                (newer, older, "older")
            };
            if counts(first) {
                stands = first.clone();
                let list = marks.entry(stands.clone()).or_default();
                if list.is_empty() {
                    list.push(format!("clash {second}, {is}"));
                    if all[first].by_person && !all.get(second).is_some_and(|it| it.by_person) {
                        list.push("said by a person".to_owned());
                    }
                }
            }
        }
        if let Some((_, main)) = exceptions
            .iter()
            .find(|(except, main)| *except == stands && counts(main))
        {
            stands = main.clone();
        }
        leads.push((code.clone(), stands));
    }

    let shown: BTreeSet<&String> = leads.iter().map(|(_, stands)| stands).collect();
    let shaken: BTreeSet<String> = sqlx::query_scalar(
        "SELECT c FROM unnest($1::text[]) c WHERE EXISTS (SELECT 1 FROM shaken(c))",
    )
    .bind(all.keys().collect::<Vec<_>>())
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    let mut checks = checks(
        db,
        &shown.iter().map(|code| (*code).clone()).collect::<Vec<_>>(),
    )
    .await?;
    let files = super::file::files_of(
        db,
        &shown.iter().map(|code| (*code).clone()).collect::<Vec<_>>(),
    )
    .await?;
    let mut items = Vec::new();
    for (code, stands) in leads {
        if shaken.contains(&stands) {
            leave(&stands, Left::ReasonChanged);
            continue;
        }
        let base = &all[&stands];
        let mut marks = marks.get(&stands).cloned().unwrap_or_default();
        marks.extend(base.from_before.map(from_before));
        marks.extend(base.outside.then(|| FROM_OUTSIDE.to_owned()));
        marks.extend(
            files
                .get(&stands)
                .and_then(|files| cairn_core::v2::file::mark(files)),
        );
        let except = exceptions
            .iter()
            .filter(|(except, main)| *main == stands && counts(except) && !shaken.contains(except));
        items.push((
            code,
            Item {
                answer: base.answer.clone(),
                rule: base.rule,
                stop: base.stop,
                marks,
                except: except
                    .map(|(except, _)| Under {
                        code: except.clone(),
                        answer: all[except].answer.clone(),
                    })
                    .collect(),
                checks: checks.remove(&stands).unwrap_or_default(),
                topic: base.topic.clone(),
                code: stands,
                ..Item::default()
            },
        ));
    }
    Ok(items)
}

/// The same for a search. It leaves nothing out, and says what is wrong with each. `then`: how it was on an
/// earlier day, so nothing of today is said about it.
pub(super) async fn found(
    db: &mut PgConnection,
    here: &Here,
    codes: &[String],
    then: bool,
) -> Result<Vec<(String, Item)>> {
    let mut all: BTreeMap<String, Base> = BTreeMap::new();
    load(db, here, codes, &mut all).await?;
    let pairs: Vec<(String, String)> =
        sqlx::query_as("SELECT older, newer FROM pairs WHERE state = 'open' AND (older = ANY($1) OR newer = ANY($1)) ORDER BY pair_id")
            .bind(codes)
            .fetch_all(&mut *db)
            .await?;
    let exceptions: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT r.on_code, e.code, e.answer FROM item_rests r JOIN items e ON e.code = r.code
          WHERE r.kind = 'except' AND e.state = 'current' AND r.on_code = ANY($1) ORDER BY e.counts_from, e.code",
    )
    .bind(codes)
    .fetch_all(&mut *db)
    .await?;
    let shaken: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT c, s.reason, s.now_is FROM unnest($1::text[]) c, LATERAL (SELECT * FROM shaken(c) LIMIT 1) s")
            .bind(codes)
            .fetch_all(&mut *db)
            .await?;
    let mut checks = checks(db, codes).await?;
    let files = super::file::files_of(db, codes).await?;
    let mut items: Vec<(String, Item)> = Vec::new();
    for code in codes {
        let Some(base) = all.get(code) else { continue };
        // An exception that was found beside its memory stands under it already.
        if items
            .iter()
            .any(|(_, item)| item.except.iter().any(|under| under.code == *code))
        {
            continue;
        }
        let mut marks = Vec::new();
        if !then {
            marks.extend(mark(base.state, base.reason).map(str::to_owned));
            marks.extend(match base.out {
                Some(Left::OtherBranch) => base
                    .on_branch
                    .as_ref()
                    .map(|branch| format!("only on {branch}")),
                Some(_) => Some("replaced on this branch".to_owned()),
                None => None,
            });
            for (older, newer) in &pairs {
                if older == code {
                    marks.push(format!("clash {newer}, newer"));
                } else if newer == code {
                    marks.push(format!("clash {older}, older"));
                }
            }
            if let Some((_, reason, now)) = shaken.iter().find(|(shaken, ..)| shaken == code) {
                let now = now
                    .as_deref()
                    .map(|now| format!(", now {now}"))
                    .unwrap_or_default();
                let reason = reason.as_deref().unwrap_or("something that changed");
                marks.push(format!("rested on {reason}{now}. Still right?"));
            }
            marks.extend(base.from_before.map(from_before));
        }
        marks.extend(base.outside.then(|| FROM_OUTSIDE.to_owned()));
        marks.extend(base.role.as_ref().map(|role| format!("for {role}")));
        marks.extend(
            files
                .get(code)
                .and_then(|files| cairn_core::v2::file::mark(files)),
        );
        let under = exceptions.iter().filter(|(main, ..)| main == code);
        items.push((
            code.clone(),
            Item {
                code: code.clone(),
                answer: base.answer.clone(),
                topic: base.topic.clone(),
                rule: base.rule,
                stop: base.stop,
                marks,
                except: under
                    .map(|(_, code, answer)| Under {
                        code: code.clone(),
                        answer: answer.clone(),
                    })
                    .collect(),
                checks: if then {
                    Vec::new()
                } else {
                    checks.remove(code).unwrap_or_default()
                },
                ..Item::default()
            },
        ));
    }
    Ok(items)
}

async fn load(
    db: &mut PgConnection,
    here: &Here,
    codes: &[String],
    all: &mut BTreeMap<String, Base>,
) -> Result<()> {
    let new: Vec<&String> = codes
        .iter()
        .filter(|code| !all.contains_key(*code))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query(&format!(
        "SELECT i.code, i.answer, i.topic, i.rule, i.stop, i.said_by IS NOT NULL OR i.rule AS by_person, i.state,
                i.state_reason, i.for_role, i.on_branch, i.heard_from = 'outside' AS outside,
                i.on_branch IS NOT NULL AND i.on_branch IS DISTINCT FROM $2 AS other_branch,
                EXISTS (SELECT 1 FROM items n WHERE n.replaces_code = i.code AND n.on_branch = $2 AND n.state = 'current') AS replaced_here,
                CASE WHEN i.old_id IS NOT NULL AND NOT i.rule AND NOT EXISTS (SELECT 1 FROM item_checks c WHERE c.code = i.code)
                      AND NOT EXISTS (SELECT 1 FROM item_log l WHERE l.code = i.code AND l.reason = 'right')
                     THEN {} END AS from_before
           FROM items i WHERE i.code = ANY($1)",
        epoch!("i.created_at")
    ))
    .bind(&new)
    .bind(&here.branch)
    .fetch_all(db)
    .await?;
    for row in rows {
        let out = match (row.get("other_branch"), row.get("replaced_here")) {
            (true, _) => Some(Left::OtherBranch),
            (_, true) => Some(Left::Replaced),
            _ => None,
        };
        let base = Base {
            answer: row.get("answer"),
            topic: row.get("topic"),
            rule: row.get("rule"),
            stop: row.get("stop"),
            by_person: row.get("by_person"),
            current: row.get::<&str, _>("state") == "current",
            state: State::parse(row.get("state")).expect("a state of the table"),
            reason: row
                .get::<Option<&str>, _>("state_reason")
                .and_then(Reason::parse),
            role: row.get("for_role"),
            on_branch: row.get("on_branch"),
            out,
            from_before: row.get("from_before"),
            outside: row.get("outside"),
        };
        all.insert(row.get("code"), base);
    }
    Ok(())
}

/// The checks of each memory. They come only to members of the project where it was born.
pub(super) async fn checks(
    db: &mut PgConnection,
    codes: &[String],
) -> Result<BTreeMap<String, Vec<CheckShown>>> {
    let rows = sqlx::query("SELECT code, n, path, has, was_at, held_commit FROM item_checks WHERE code = ANY($1) ORDER BY code, n")
        .bind(codes)
        .fetch_all(db)
        .await?;
    let mut checks: BTreeMap<String, Vec<CheckShown>> = BTreeMap::new();
    for row in rows {
        checks.entry(row.get("code")).or_default().push(CheckShown {
            n: row.get("n"),
            path: row.get("path"),
            has: row.get("has"),
            was_at: row.get("was_at"),
            held_commit: row.get("held_commit"),
            last_result: None,
            last_at: None,
        });
    }
    Ok(checks)
}
