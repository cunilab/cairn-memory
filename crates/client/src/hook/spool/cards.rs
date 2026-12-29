//! Confirmed rule cards. A card counts as shown only once a hook printed it, so each printed block
//! leaves one record here until the server confirms or cancels it.

use super::handover::{NOT_YET, TAKE_OVER};
use super::sender::MAX_RETRY_SHIFT;
use super::{Route, Spool, create_tree, fault, now, read, replace};
use crate::{Client, Error};
use cairn_core::account::ClientKind;
use cairn_core::capture::{ChatContext, WorkContext};
use cairn_core::id::new_id;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The confirmed poll.
pub(crate) const POLL: &str = "/cairn-memory/session/rule-cards";
const ACK: &str = "/cairn-memory/session/rule-cards/ack";
/// The server takes this many receipts of one session in a request.
const BATCH: usize = 20;

/// The device a confirmed poll is made for, once it sends in order.
pub(crate) struct CardRoute {
    pub person: String,
    pub device: String,
    /// What the last discover said of `rule_cards`, and when.
    pub offered: bool,
    pub observed_at: u64,
}

#[derive(Deserialize, Serialize)]
struct Marker {
    receipts: Vec<String>,
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat: Option<ChatContext>,
    origin: String,
    person: String,
    device: String,
    /// The token it was printed under, as the spool names it.
    fingerprint: String,
    #[serde(default)]
    retry_count: u8,
    #[serde(default)]
    retry_at: u64,
    /// Why it is held, when a person can act on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held: Option<String>,
    /// The last try was refused, or no try can be made: not work a drainer stays for.
    #[serde(default)]
    refused: bool,
}

fn markers(dir: &Path) -> Vec<(PathBuf, Marker)> {
    fs::read_dir(dir.join("cards"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        // A name with another extension is a record still being written.
        .filter(|path| path.extension().is_some_and(|end| end == "json"))
        .filter_map(|path| Some((read(&path).ok()?, path)))
        .map(|(marker, path)| (path, marker))
        .collect()
}

impl Spool {
    pub(crate) fn card_route(&self) -> Option<CardRoute> {
        let route = self.route().ok()??;
        route.epoch?;
        Some(CardRoute {
            device: route.owner.device?,
            person: route.owner.person,
            offered: route.rule_cards,
            observed_at: route.observed_at,
        })
    }

    /// The receipts of `session` already printed, from any state folder of this profile.
    pub(crate) fn printed_cards(&self, session: &str) -> BTreeSet<String> {
        let others = self.other_folders();
        let others = others.iter().map(|folder| self.at(folder).dir);
        std::iter::once(self.dir.clone())
            .chain(others)
            .flat_map(|dir| markers(&dir))
            .filter(|(_, marker)| marker.session_id == session)
            .flat_map(|(_, marker)| marker.receipts)
            .collect()
    }

    /// Records one printed block for confirmation. Synced before it returns.
    pub(crate) fn record_cards(
        &self,
        route: CardRoute,
        session: &str,
        chat: Option<&ChatContext>,
        receipts: Vec<String>,
    ) -> io::Result<()> {
        fault("card-printed");
        let dir = self.dir.join("cards");
        create_tree(&dir)?;
        replace(
            &dir.join(format!("{}.json", new_id("card"))),
            &Marker {
                receipts,
                session_id: session.to_owned(),
                chat: chat.cloned(),
                origin: self.config.url().to_owned(),
                person: route.person,
                device: route.device,
                fingerprint: self.fingerprint.clone(),
                retry_count: 0,
                retry_at: 0,
                held: None,
                refused: false,
            },
        )?;
        fault("card-marked");
        Ok(())
    }

    /// Confirms this session's printed cards from a hook, when it still has time.
    pub(crate) fn confirm_cards(&self, agent: &str, session: &str) {
        let timeout = Duration::from_secs(2);
        if super::super::budget::network(timeout) < Duration::from_millis(300) {
            return;
        }
        let Ok(Some(route)) = self.route() else {
            return;
        };
        let client = Client::identified(
            self.config.clone(),
            super::super::deadline(timeout),
            agent,
            ClientKind::Hook,
        );
        send(self, &client, &route, Some(session));
    }
}

/// Whether a record waits that this drainer may still send and no other config file's does. A
/// refused one stays, and the drainers later hooks start try it again.
pub(super) fn waiting(spool: &Spool, others: &BTreeSet<String>) -> bool {
    markers(&spool.dir)
        .iter()
        .any(|(_, marker)| !marker.refused && !others.contains(&marker.fingerprint))
}

pub(super) fn count(spool: &Spool) -> usize {
    markers(&spool.dir)
        .iter()
        .map(|(_, marker)| marker.receipts.len())
        .sum()
}

/// What doctor says: only the cards held for a reason a person can act on.
pub(super) fn held(spool: &Spool) -> Vec<String> {
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    for (_, marker) in markers(&spool.dir) {
        if let Some(reason) = marker.held {
            *reasons.entry(reason).or_default() += marker.receipts.len();
        }
    }
    reasons
        .into_iter()
        .map(|(reason, cards)| match cards {
            1 => format!("1 shown rule card waits for confirmation: {reason}"),
            cards => format!("{cards} shown rule cards wait for confirmation: {reason}"),
        })
        .collect()
}

/// Acknowledges the records this device may send, of one session when `only` names it. One group's
/// refusal does not stop the others.
pub(super) fn send(spool: &Spool, client: &Client, route: &Route, only: Option<&str>) {
    let Some(device) = route
        .owner
        .device
        .as_deref()
        .filter(|_| route.epoch.is_some())
    else {
        return;
    };
    let waiting = markers(&spool.dir);
    if waiting.is_empty() {
        return;
    }
    let others = spool.other_tokens();
    // One request carries one session and one chat.
    let mut groups: BTreeMap<(String, String), Vec<(PathBuf, Marker)>> = BTreeMap::new();
    for (path, mut marker) in waiting {
        if only.is_some_and(|session| session != marker.session_id)
            || marker.origin != spool.config.url()
            // A wait this long ahead means the clock was set back.
            || (1..=1 << MAX_RETRY_SHIFT).contains(&marker.retry_at.saturating_sub(now()))
        {
            continue;
        }
        let same_person = marker.person == route.owner.person;
        if !same_person || marker.device != device && !route.replaced.contains(&marker.device) {
            // Another config file's own are sent by its drainer.
            if !others.contains(&marker.fingerprint) {
                let (held, refused) = if same_person {
                    let reason = route.unmoved.get(&marker.device);
                    let refused = reason.is_some() && !route.pending.contains(&marker.device);
                    (reason.filter(|reason| *reason != NOT_YET).cloned(), refused)
                } else {
                    let reason = "they were shown under another account's device token";
                    (Some(reason.to_owned()), true)
                };
                if (&held, refused) != (&marker.held, marker.refused) {
                    (marker.held, marker.refused) = (held, refused);
                    let _ = replace(&path, &marker);
                }
            }
            continue;
        }
        groups
            .entry((marker.session_id.clone(), json!(marker.chat).to_string()))
            .or_default()
            .push((path, marker));
    }
    for ((session, _), group) in groups {
        let (settled, error) = acknowledge(spool, client, device, &session, &group);
        let held = error.as_ref().and_then(actionable);
        // Without an error the server answered and left these receipts out.
        let refused = error.as_ref().is_none_or(|error| {
            matches!(
                error,
                Error::Status {
                    status: 401 | 403 | 404 | 405,
                    ..
                }
            )
        });
        for (path, mut marker) in group {
            marker.receipts.retain(|id| !settled.contains(id));
            if marker.receipts.is_empty() {
                let _ = fs::remove_file(&path);
            } else {
                marker.retry_count = marker.retry_count.saturating_add(1).min(MAX_RETRY_SHIFT);
                marker.retry_at = now() + (1 << marker.retry_count);
                marker.held = held.map(str::to_owned);
                marker.refused = refused;
                let _ = replace(&path, &marker);
            }
        }
    }
}

/// The receipts the server settled, and what kept it from answering for the others.
fn acknowledge(
    spool: &Spool,
    client: &Client,
    device: &str,
    session: &str,
    group: &[(PathBuf, Marker)],
) -> (BTreeSet<String>, Option<Error>) {
    let mut settled = BTreeSet::new();
    let replaced: BTreeSet<&str> = group
        .iter()
        .map(|(_, marker)| marker.device.as_str())
        .filter(|saved| *saved != device)
        .collect();
    // A replaced device's cards move to this one first.
    if !replaced.is_empty() {
        let proof = match spool.proof() {
            Ok(proof) => proof,
            Err(error) => return (settled, Some(super::spool_error(error))),
        };
        for source in replaced {
            let body = json!({"session_id": session, "installation_proof": proof,
                              "source_device_id": source});
            match client.post(TAKE_OVER, &body) {
                Ok(_) => {}
                // Refused for good: the acknowledgement says what became of each card.
                Err(Error::Status { status, .. })
                    if (400..500).contains(&status) && status != 429 => {}
                Err(error) => return (settled, Some(error)),
            }
        }
    }
    let context = WorkContext {
        chat: group.first().and_then(|(_, marker)| marker.chat.clone()),
        ..WorkContext::default()
    };
    let receipts: BTreeSet<&str> = group
        .iter()
        .flat_map(|(_, marker)| marker.receipts.iter().map(String::as_str))
        .collect();
    for chunk in receipts.into_iter().collect::<Vec<_>>().chunks(BATCH) {
        let body = json!({"session_id": session, "context": context, "receipts": chunk});
        match client.post(ACK, &body) {
            Ok(reply) => settled.extend(
                reply["receipts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|receipt| {
                        matches!(receipt["status"].as_str(), Some("confirmed" | "cancelled"))
                    })
                    .filter_map(|receipt| receipt["id"].as_str().map(str::to_owned)),
            ),
            Err(error) => return (settled, Some(error)),
        }
    }
    (settled, None)
}

pub(super) fn actionable(error: &Error) -> Option<&'static str> {
    match error {
        // A new token would not help, and this one works again once the account is open.
        error if error.account_closed() => Some(crate::ACCOUNT_CLOSED),
        Error::Status { status: 401, .. } => Some(
            "the server refused this device token; run `cairn setup <server-url>` with a new one",
        ),
        Error::Status {
            status: 404 | 405, ..
        } => Some("the server cannot confirm rule cards; update the server"),
        _ => None,
    }
}
