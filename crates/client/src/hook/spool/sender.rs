use super::handover::{self, TAKE_OVER};
use super::journal::{
    Admission, Boundary, Checkpoint, Frame, Journal, Kind, Next, Owner, Record, Ticket, Witness,
    invalid, lock,
};
use super::{Route, Spool, create_tree, fault, now, optional, private_options, replace, transfer};
use crate::{Client, Error};
use cairn_core::account::ClientKind;
use cairn_core::id::sha256_hex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) const DISCOVER: &str = "/cairn-memory/hook-writer/discover";
const CLAIM: &str = "/cairn-memory/hook-writer/claim";
const ENROLL: &str = "/cairn-memory/hook-writer/enroll";
const EVENTS: &str = "/cairn-memory/hook-events";
const APPLY_LEGACY: &str = "/cairn-memory/hook-events/apply-legacy";
const CACHE_SECONDS: u64 = 60;
/// The retry pause doubles up to two to this power, in seconds.
pub(super) const MAX_RETRY_SHIFT: u8 = 6;
/// The outcome of a send that never counted: it did not leave, or was refused before any write.
const UNSENT: &str = "unsent";
/// How long after its first send an unconfirmed capture is sent again: well inside the seven days
/// a server keeps what it compares a repeat with, so one it has no copy of never arrived.
const RESEND_SECONDS: u64 = 24 * 60 * 60;
/// How far ahead of this clock that first send may lie and still be believed.
const CLOCK_SLACK_SECONDS: u64 = 5 * 60;
const PROOF_REFUSED: &str = "this device token only sends from another state folder, which Cairn \
     cannot find, so nothing here is sent. Rotate token keeps the same device and does not help: \
     add a new device in the web console and run `cairn setup <server-url>` with its token. New conversations \
     are then sent, and work already waiting here stays unsent";

fn request_error(error: Error) -> &'static str {
    match error {
        // Nothing to refresh: the same token works again once the account is open.
        error if error.account_closed() => crate::ACCOUNT_CLOSED,
        Error::Status { status: 401, .. } => "writer authentication needs refresh",
        Error::Status { status: 403, .. } => "session scope denied",
        Error::Status { status: 409, .. } => "ordered session writer conflict",
        Error::Status { status: 413, .. } => "request exceeds server limit",
        Error::Status { status: 429, .. } => "server rate limited",
        Error::Status {
            status: 400 | 422, ..
        } => "request frame rejected",
        _ => "requested route unavailable",
    }
}

/// Whether an unconfirmed send may be made again. Every release answers a repeat of a capture's
/// event and content before it writes. A second session end could close the work of a later run.
pub(super) fn may_resend(kind: Kind, first_send: Option<u64>) -> bool {
    kind == Kind::Capture
        && first_send.is_some_and(|at| {
            at <= now() + CLOCK_SLACK_SECONDS && now().saturating_sub(at) < RESEND_SECONDS
        })
}

/// How long ago a capture sent before was first sent, while that still allows another send. An
/// older release queued a capture right after the send that failed, so for an imported one the
/// queue time stands for it (0.1.20 recorded none, which reads as far too old).
fn resend_age(admission: &Admission, ticket: &Ticket) -> Option<u64> {
    let first_send = ticket
        .attempted_at
        .or(admission.imported.then_some(admission.at));
    first_send
        .filter(|_| may_resend(admission.kind, first_send))
        .map(|at| now().saturating_sub(at))
}

fn request_timeout() -> Duration {
    super::super::deadline(Duration::from_secs(2))
}

fn client(spool: &Spool, agent: &str) -> Client {
    Client::identified(
        spool.config.clone(),
        request_timeout(),
        agent,
        ClientKind::Hook,
    )
}

fn negotiate(spool: &Spool, client: &Client) -> Result<(Route, bool), &'static str> {
    let previous = spool.route().map_err(|_| "owner evidence is unreadable")?;
    let mut route = match client.post(DISCOVER, &json!({})) {
        Ok(reply) if reply["version"] == 1 && reply["origin"] == spool.config.url() => Route {
            owner: Owner {
                person: text(&reply["person_id"])?.to_owned(),
                device: Some(text(&reply["device_id"])?.to_owned()),
            },
            epoch: reply["installation_epoch"].as_i64(),
            max_entries: usize::try_from(reply["max_entries"].as_u64().ok_or("missing limits")?)
                .map_err(|_| "invalid limits")?
                .clamp(1, 20),
            max_bytes: usize::try_from(reply["max_bytes"].as_u64().ok_or("missing limits")?)
                .map_err(|_| "invalid limits")?,
            observed_at: now(),
            replaced: Vec::new(),
            unmoved: Default::default(),
            pending: Default::default(),
            rule_cards: reply["rule_cards"] == true,
        },
        Ok(_) => return Err("ordered origin or protocol is unverified"),
        Err(Error::Status {
            status: 404 | 405, ..
        }) => {
            if previous.as_ref().is_some_and(|route| route.epoch.is_some()) {
                return Err(SERVER_ROLLED_BACK);
            }
            let health = client.get("/cairn-memory/health").map_err(request_error)?;
            if health["service"] != "cairn-server"
                || !health["version"]
                    .as_str()
                    .and_then(crate::update::parse_version)
                    .is_some_and(|version| ((0, 1, 19)..=(0, 1, 21)).contains(&version))
            {
                return Err("legacy server version is unverified");
            }
            let me = client.get("/cairn-memory/auth/me").map_err(request_error)?;
            let person = text(&me["person_id"])?.to_owned();
            let device = previous
                .as_ref()
                .filter(|route| route.owner.person == person)
                .and_then(|route| route.owner.device.clone());
            return Ok((
                Route {
                    owner: Owner { person, device },
                    epoch: None,
                    max_entries: 1,
                    max_bytes: 0,
                    observed_at: now(),
                    replaced: Vec::new(),
                    unmoved: Default::default(),
                    pending: Default::default(),
                    rule_cards: false,
                },
                false,
            ));
        }
        Err(error) => return Err(request_error(error)),
    };
    if previous.as_ref().is_some_and(|previous| {
        previous.owner.person != route.owner.person
            || previous.owner.device.is_some() && previous.owner.device != route.owner.device
    }) {
        return Err("authenticated device or person differs from the durable binding");
    }
    if route.epoch.is_none() && previous.is_some_and(|previous| previous.epoch.is_some()) {
        return Err("ordered installation evidence is absent");
    }
    route.observed_at = now();
    Ok((route, true))
}

fn text(value: &Value) -> Result<&str, &'static str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("authenticated evidence is missing")
}

/// The hold for a device that sends in order, on a server from before that.
pub(super) const SERVER_ROLLED_BACK: &str = "ordered server unavailable after activation";

pub(super) fn pass(spool: &Spool) -> io::Result<()> {
    create_tree(&spool.dir)?;
    let Some(_activation) = lock(&spool.dir.join("activation.lock"))? else {
        return Ok(());
    };
    let client = client(spool, "");
    let (mut route, ordered) = match negotiate(spool, &client) {
        Ok(route) => route,
        Err(reason) => {
            replace(&spool.dir.join("cutover-hold"), &reason)?;
            let depth = spool.snapshot();
            return replace(&spool.dir.join("depth"), &depth);
        }
    };
    let owners = spool.dir.join("owners");
    create_tree(&owners)?;
    // A check that cannot run proves nothing: cutover waits, and delivery goes on as before.
    let mut blocker = if route.epoch.is_none() {
        transfer::blockers(spool).unwrap_or_else(|error| Some(format!("cutover waits: {error}")))
    } else {
        None
    };
    let mut ready = blocker.is_none();
    // Work of a replaced device token moves to this one.
    let _ = spool.note_config();
    let handover = if ordered {
        handover::check(spool, &client, &route.owner).unwrap_or_default()
    } else {
        Default::default()
    };
    route.replaced.clone_from(&handover.replaced);
    route.unmoved = handover.unmoved;
    route.pending.clone_from(&handover.pending);
    if ready {
        (ready, blocker) =
            transfer::import(spool, &route, &handover.pending).unwrap_or_else(|error| {
                let reason = format!("cutover waits: legacy transfer cannot finish: {error}");
                (false, Some(reason))
            });
    }
    // For an enrolled device the server answers this only to the proof it accepted.
    if ordered
        && (route.epoch.is_some() || ready)
        && let Some(device) = route.owner.device.clone()
    {
        match enroll(spool, &client, &device) {
            Ok(epoch) => route.epoch = Some(epoch),
            // Nothing ordered can be sent, and no hook should start signing with this proof.
            Err(PROOF_REFUSED) => {
                replace(&spool.dir.join("cutover-hold"), &Some(PROOF_REFUSED))?;
                return replace(&spool.dir.join("depth"), &spool.snapshot());
            }
            Err(reason) if route.epoch.is_none() => blocker = Some(reason.to_owned()),
            Err(_) => {}
        }
    }
    // Nothing moves until this device sends in order itself.
    if route.epoch.is_none() {
        route.replaced.clear();
    }
    replace(&owners.join(&spool.fingerprint), &route)?;
    replace(&spool.dir.join("cutover-hold"), &blocker)?;
    replace(
        &spool.dir.join("unretired-sessions"),
        &transfer::unretired_sessions(spool)?,
    )?;
    drop(_activation);
    // Sessions that legacy input may precede are listed above and held one by one.
    scan(spool, &client, &route)?;
    // After the captures: a confirmation never delays one.
    super::cards::send(spool, &client, &route, None);
    let depth = spool.snapshot();
    replace(&spool.dir.join("depth"), &depth)
}

/// Enrolls this state folder's installation proof, or has the server confirm it. A refused proof
/// that was never accepted gives way to one the server accepted from another recorded folder, so a
/// moved `XDG_STATE_HOME` still sends. The proof stays out of the spool and the config folder.
fn enroll(spool: &Spool, client: &Client, device: &str) -> Result<i64, &'static str> {
    // One proof serves every server of this folder, so their drainers enroll one at a time. Only
    // drainers come here: no hook waits on this lock.
    let _one_at_a_time = private_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(spool.installation.with_extension("lock"))
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|_| "installation proof cannot be recorded")?;
    let ask = |proof: &str| {
        client
            .post(ENROLL, &json!({"installation_proof": proof}))
            .map(|reply| {
                (reply["device_id"].as_str() == Some(device))
                    .then(|| reply["installation_epoch"].as_i64())
                    .flatten()
            })
    };
    let confirmed = |proof: &str, epoch: Option<i64>| {
        let epoch = epoch.ok_or("installation enrollment could not be verified")?;
        spool
            .accept(device, proof)
            .map_err(|_| "installation proof cannot be recorded")?;
        Ok(epoch)
    };
    let proof = spool
        .proof()
        .map_err(|_| "installation proof is unreadable")?;
    spool
        .offer(device, &proof)
        .map_err(|_| "installation proof cannot be recorded")?;
    match ask(&proof) {
        Ok(epoch) => confirmed(&proof, epoch),
        Err(Error::Status { status: 401, .. }) => {
            spool
                .withdraw_offer()
                .map_err(|_| "installation proof cannot be recorded")?;
            let mut refusal = PROOF_REFUSED;
            // An accepted proof is never replaced: the server moved on from it on purpose.
            if !spool.was_accepted(&proof) {
                for folder in spool.other_folders() {
                    let Some(theirs) = spool.at(&folder).accepted_proof(device) else {
                        continue;
                    };
                    match ask(&theirs) {
                        Ok(epoch) => {
                            super::barrier("proof-replace")
                                .map_err(|_| "installation proof cannot be recorded")?;
                            replace(&spool.installation, &theirs)
                                .map_err(|_| "installation proof cannot be recorded")?;
                            return confirmed(&theirs, epoch);
                        }
                        Err(Error::Status { status: 401, .. }) => {}
                        // Not an answer about that proof: ask again later.
                        Err(error) => refusal = request_error(error),
                    }
                }
            }
            Err(refusal)
        }
        Err(error) => Err(request_error(error)),
    }
}

pub(super) fn hook_pass(spool: &Spool, agent: &str, session: &str) -> io::Result<()> {
    let Some(route) = spool
        .route()?
        .filter(|route| now().abs_diff(route.observed_at) < CACHE_SECONDS)
    else {
        return Ok(());
    };
    let cutoff = Instant::now() + super::super::budget::local(Duration::from_millis(50));
    if Instant::now() < cutoff {
        let cursor = spool.dir.join("scan-cursor");
        let journal = optional::<std::path::PathBuf>(&cursor)?
            .and_then(|path| Journal::open(path).ok())
            .filter(|journal| {
                journal.checkpoint().is_ok_and(|state| {
                    state.reason.is_none() && journal.has_pending(&state).unwrap_or(false)
                })
            })
            .unwrap_or_else(|| spool.journal(session));
        if journal.dir.join("initial").exists() && !behind_imported_prefix(spool, &journal) {
            drain(spool, &client(spool, agent), &route, &journal, true)?;
        }
    }
    Ok(())
}

/// An agent waits for this session. `at_once`: also when the last try failed a moment ago.
pub(super) fn session_pass(
    spool: &Spool,
    agent: &str,
    session: &str,
    at_once: bool,
) -> io::Result<()> {
    let Some(route) = spool
        .route()?
        .filter(|route| now().abs_diff(route.observed_at) < CACHE_SECONDS)
    else {
        return Ok(());
    };
    let journal = spool.journal(session);
    if !journal.dir.join("initial").exists() || behind_imported_prefix(spool, &journal) {
        return Ok(());
    }
    if at_once && let Some(_replay) = journal.replay_lock()? {
        let mut state = journal.checkpoint()?;
        if state.retry_at != 0 {
            state.retry_at = 0;
            journal.save(&state)?;
        }
    }
    drain(spool, &client(spool, agent), &route, &journal, true)
}

pub(super) fn directories(parent: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let paths = match fs::read_dir(parent) {
        Ok(paths) => paths,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = paths
        .filter_map(|path| path.ok().map(|path| path.path()))
        .collect::<Vec<_>>();
    paths.sort();
    Ok(paths)
}

fn scan(spool: &Spool, client: &Client, route: &Route) -> io::Result<()> {
    let cursor = spool.dir.join("scan-cursor");
    let imported_root = spool.dir.join("imported");
    let mut paths = directories(&imported_root)?;
    paths.extend(directories(&spool.sessions())?);
    if paths.is_empty() {
        return Ok(());
    }
    let previous = optional::<std::path::PathBuf>(&cursor)?;
    if let Some(previous) = previous {
        let offset = paths
            .iter()
            .position(|path| *path == previous)
            .map_or(0, |index| (index + 1) % paths.len());
        paths.rotate_left(offset);
    }
    let mut visited = 0;
    for path in paths {
        let Ok(journal) = Journal::open(path.clone()) else {
            continue;
        };
        if !needs_a_visit(&journal, route) {
            journal.unmark_if_read();
            continue;
        }
        if visited == 32 {
            break;
        }
        visited += 1;
        replace(&cursor, &path)?;
        if behind_imported_prefix(spool, &journal) {
            record_hold(&journal, "earlier legacy prefix is unresolved");
            continue;
        }
        if let Err(error) = drain(spool, client, route, &journal, false) {
            let reason = if error.kind() == io::ErrorKind::InvalidData {
                "journal or ticket evidence requires recovery"
            } else {
                "journal I/O incomplete"
            };
            record_hold(&journal, reason);
        }
        journal.unmark_if_read();
    }
    Ok(())
}

/// Whether a drain pass has something to do here: work, a hold to review, a settled body to retire
/// or a receipt to acknowledge. A journal that cannot say is visited, to record why.
fn needs_a_visit(journal: &Journal, route: &Route) -> bool {
    let Ok(state) = journal.checkpoint() else {
        return true;
    };
    let unacknowledged = route.epoch.is_some()
        && state.writer_epoch.is_some()
        && state.acknowledge_scope.is_some()
        && state
            .next_sequence
            .is_some_and(|next| state.acknowledged_through < next - 1);
    state.reason.is_some()
        || unacknowledged
        || journal.has_pending(&state).unwrap_or(true)
        || journal.has_body(&state).unwrap_or(true)
}

/// A session's own journal waits for the captures an older release queued for it.
fn behind_imported_prefix(spool: &Spool, journal: &Journal) -> bool {
    let imported = spool.dir.join("imported");
    if journal.dir.parent() == Some(imported.as_path()) {
        return false;
    }
    let prefix = Journal::new(&imported, &journal.session);
    prefix.dir.join("initial").exists()
        && prefix
            .checkpoint()
            .and_then(|state| prefix.read_from(&state))
            .map_or(true, |tail| !tail.is_empty())
}

/// Records why a session is held where its journal still allows it. A damaged journal is named
/// by doctor and never stops the other sessions.
fn record_hold(journal: &Journal, reason: &str) {
    if let Ok(Some(_replay)) = journal.replay_lock()
        && let Ok(Some(_metadata)) = journal.metadata_lock()
        && let Ok(mut state) = journal.checkpoint()
    {
        let _ = hold(journal, &mut state, reason, false);
    }
}

/// The position moved on: whatever held the session is over.
fn advance(state: &mut Checkpoint, offset: u64) {
    state.offset = offset;
    state.reason = None;
    state.retry_count = 0;
    state.retry_at = 0;
}

fn hold(journal: &Journal, state: &mut Checkpoint, reason: &str, backoff: bool) -> io::Result<()> {
    state.reason = Some(reason.to_owned());
    if backoff {
        state.retry_count = state.retry_count.saturating_add(1).min(MAX_RETRY_SHIFT);
        state.retry_at = now() + (1 << state.retry_count);
    }
    journal.save(state)
}

/// Whether `owner` is a device that this computer replaced with the route's, of the same account.
fn replaced_by(owner: &Owner, route: &Route) -> bool {
    owner.person == route.owner.person
        && owner
            .device
            .as_ref()
            .is_some_and(|device| route.replaced.contains(device))
}

/// Whether the route's device may send what `owner` saved.
pub(super) fn ours(owner: &Owner, route: &Route) -> bool {
    owner.person == route.owner.person
        && owner.device.is_some()
        && owner.device == route.owner.device
        || replaced_by(owner, route)
}

fn admission_allowed(
    spool: &Spool,
    admission: &Admission,
    route: &Route,
    state: &Checkpoint,
) -> io::Result<bool> {
    if state
        .owner
        .as_ref()
        .is_some_and(|old| old.person != route.owner.person)
    {
        return Ok(false);
    }
    if admission.fingerprint == spool.fingerprint {
        // The old route never learns a device. What this credential admitted then needs only the
        // same person; work waiting from an earlier one still has to prove its owner below.
        return Ok(state
            .owner
            .as_ref()
            .is_none_or(|old| old.device.is_none() || ours(old, route)));
    }
    let previous: Option<Route> = optional(&spool.dir.join("owners").join(&admission.fingerprint))?;
    Ok(previous.is_some_and(|previous| ours(&previous.owner, route)))
}

/// Whether the session's next entry is for the drainer of another config file: saved with a token
/// in `others`, which this device cannot send for.
pub(super) fn theirs(
    spool: &Spool,
    journal: &Journal,
    state: &Checkpoint,
    route: &Route,
    others: &BTreeSet<String>,
) -> io::Result<bool> {
    let Next::Record(frame) = journal.next_head(state, u64::MAX)? else {
        return Ok(false);
    };
    let Record::Admission(admission) = &frame.record else {
        return Ok(false);
    };
    Ok(others.contains(&admission.fingerprint)
        && !admission_allowed(spool, admission, route, state)?)
}

/// Why the current token does not send what another one saved.
fn refusal(
    spool: &Spool,
    admission: &Admission,
    route: &Route,
    state: &Checkpoint,
) -> io::Result<String> {
    let saved: Option<Route> = optional(&spool.dir.join("owners").join(&admission.fingerprint))?;
    let others = [
        state.owner.as_ref(),
        saved.as_ref().map(|saved| &saved.owner),
    ];
    if others
        .iter()
        .flatten()
        .any(|old| old.person != route.owner.person)
    {
        return Ok("this work belongs to another account's device token".to_owned());
    }
    Ok(others
        .iter()
        .flatten()
        .find_map(|old| route.unmoved.get(old.device.as_ref()?))
        .cloned()
        .unwrap_or_else(|| "credential ownership or handoff is unresolved".to_owned()))
}

fn context(admission: &Admission) -> Value {
    match admission.kind {
        Kind::Capture | Kind::Observation | Kind::Probe => admission
            .body
            .get("context")
            .filter(|context| context.is_object())
            .cloned()
            .unwrap_or_else(|| json!({})),
        Kind::Close | Kind::Checkpoint => admission.body.get("_context").cloned().unwrap_or_else(
            || json!({"project_id": admission.body["project_id"], "chat": admission.body["chat"]}),
        ),
    }
}

fn scoped_context(admission: &Admission) -> Value {
    let work = context(admission);
    json!({"project_id":work["project_id"], "chat":work["chat"]})
}

fn fold(
    state: &mut Checkpoint,
    admission: &Admission,
    outcome: &Value,
    ticket: &Ticket,
    session: &str,
) {
    let scope = scoped_context(admission);
    let chain = state.chains.entry(admission.chain.clone()).or_default();
    match admission.kind {
        Kind::Capture if outcome["result"] == "captured" => {
            chain.scope = scope;
            chain.closed = false;
            chain.observed = None;
            chain.legacy_fresh = ticket.sequence.is_none();
            chain.witness = outcome["generation"].as_i64().and_then(|generation| {
                let wire = serde_json::to_string(ticket.entry.as_ref()?).ok()?;
                Some(Witness {
                    transport: admission.id.clone(),
                    digest: sha256_hex(&[session, &wire]),
                    generation,
                    context: context(admission),
                })
            });
        }
        // Stored by an earlier, uncertain dispatch of this chain: it may have reopened the run.
        Kind::Capture if outcome["reconciled"] == true => chain.closed = false,
        Kind::Close => {
            chain.closed = true;
            chain.probe = None;
            chain.legacy_fresh = false;
            if ticket.sequence.is_none() {
                chain.observed = None;
            }
        }
        _ => {}
    }
}

fn observe(chain: &mut super::journal::Chain, admission: &Admission) {
    if chain.probe.as_deref() != admission.body["probe"].as_str() {
        return;
    }
    let observed = &admission.body["observation"];
    if (chain.witness.is_none() && !chain.legacy_fresh)
        || observed["generation"].as_i64().is_some_and(|generation| {
            chain
                .witness
                .as_ref()
                .is_none_or(|witness| generation >= witness.generation)
        })
    {
        chain.scope = scoped_context(admission);
        chain.observed = Some(observed.clone());
    }
}

fn same_ticket(a: &Ticket, b: &Ticket) -> bool {
    a.number == b.number && a.admission == b.admission && a.position == b.position
}

fn finish(
    journal: &Journal,
    state: &mut Checkpoint,
    admission: &Admission,
    ticket: &Ticket,
    outcome: Value,
) -> io::Result<()> {
    let mut settled = ticket.clone();
    settled.outcome = Some(outcome.clone());
    journal.sync_ticket(&settled)?;
    fault("ack");
    fold(state, admission, &outcome, ticket, &journal.session);
    if let Some(sequence) = ticket.sequence
        && outcome["local"] != true
    {
        state.next_sequence = Some(sequence.checked_add(1).ok_or_else(invalid)?);
        state.acknowledge_scope = Some(scoped_context(admission));
    }
    state.pending.remove(0);
    advance(state, ticket.position.end);
    state.ticket += 1;
    journal.save(state)?;
    journal.forget_ticket(ticket.number)
}

/// A close that needs nothing keeps its place in the journal without using a sequence number.
fn settle_close(
    journal: &Journal,
    state: &mut Checkpoint,
    admission: &Admission,
    frame: &Frame,
) -> io::Result<()> {
    if state.pending.is_empty() {
        let fingerprint = admission.fingerprint.clone();
        journal.publish(state, frame, admission, fingerprint, None)?;
    }
    let ticket = state.pending[0].clone();
    let outcome = json!({"result":"no_op", "local":true});
    finish(journal, state, admission, &ticket, outcome)
}

/// A close that cannot be bound is a proven no-op only once the server shows its run has ended,
/// never while the run is open: until then it is held with `reason`. True when it was settled.
fn settle_ended_or_hold(
    client: &Client,
    route: &Route,
    journal: &Journal,
    admission: &Admission,
    frame: &Frame,
    reason: &str,
) -> io::Result<bool> {
    // The chat must still match; the folder the session ended in may name another project.
    let query =
        json!({"session_id":journal.session, "context":{"chat":context(admission)["chat"]}});
    let claim = client
        .post(DISCOVER, &query)
        .ok()
        .filter(|reply| reply["person_id"].as_str() == Some(route.owner.person.as_str()))
        .map(|mut reply| reply["session_claim"].take());
    let Some(_metadata) = journal.metadata_lock()? else {
        return Ok(false);
    };
    let mut state = journal.checkpoint()?;
    let ended = claim.is_some_and(|claim| {
        claim["run_ended"] == true
            // A numbered close settles here only if the server never committed that number.
            && state.pending.first().and_then(|ticket| ticket.sequence).is_none_or(|sequence| {
                claim["stream"]["committed_through"]
                    .as_i64()
                    .is_some_and(|through| through < sequence)
            })
    });
    if ended {
        settle_close(journal, &mut state, admission, frame)?;
    } else {
        hold(journal, &mut state, reason, true)?;
    }
    Ok(ended)
}

fn drain(
    spool: &Spool,
    client: &Client,
    route: &Route,
    journal: &Journal,
    hook: bool,
) -> io::Result<()> {
    let Some(_replay) = journal.replay_lock()? else {
        return Ok(());
    };
    let mut state = journal.checkpoint()?;
    // A time further off than any pause was set by a clock since turned back.
    if (1..=1 << MAX_RETRY_SHIFT).contains(&state.retry_at.saturating_sub(now())) {
        return Ok(());
    }
    // The writer of a replaced device is dead: the next send moves the session and claims it again.
    if state.writer_epoch.is_some()
        && state
            .owner
            .as_ref()
            .is_some_and(|old| replaced_by(old, route))
    {
        if hook {
            return Ok(());
        }
        let Some(_metadata) = journal.metadata_lock()? else {
            return Ok(());
        };
        state = journal.checkpoint()?;
        state.writer_epoch = None;
        journal.save(&state)?;
    }
    let proof = if route.epoch.is_some() {
        Some(spool.proof()?)
    } else {
        None
    };
    if !hook
        && let (Some(proof), Some(epoch), Some(next), Some(scope)) = (
            proof.as_deref(),
            state.writer_epoch,
            state.next_sequence,
            state.acknowledge_scope.as_ref(),
        )
        && state.acknowledged_through < next - 1
    {
        let through = next - 1;
        let ack = client.post(
            "/cairn-memory/hook-events/ack",
            &json!({
                "session_id":journal.session, "writer_epoch":epoch, "installation_proof":proof,
                "through": through, "project_id":scope["project_id"], "chat":scope["chat"]
            }),
        );
        super::barrier("ack-floor-pause")?;
        if let Ok(reply) = ack
            && reply["compacted_through"]
                .as_i64()
                .is_some_and(|value| value >= through)
            && let Some(_metadata) = journal.metadata_lock()?
        {
            state = journal.checkpoint()?;
            state.acknowledged_through = through;
            journal.save(&state)?;
        }
    }
    // Set once the server turns out to lack the operation for a capture sent before.
    let mut unsupported = false;
    for _ in 0..if hook { 1 } else { 20 } {
        let Some(meta) = journal.metadata_lock()? else {
            return Ok(());
        };
        state = journal.checkpoint()?;
        if optional::<std::collections::BTreeSet<String>>(&spool.dir.join("unretired-sessions"))?
            .is_some_and(|sessions| sessions.contains(&sha256_hex(&[&journal.session])))
        {
            return hold(
                journal,
                &mut state,
                "a legacy source may precede this session",
                false,
            );
        }
        if let Some(reason) = optional::<String>(
            &spool
                .dir
                .join("holds")
                .join(sha256_hex(&[&journal.session])),
        )? {
            return hold(journal, &mut state, &reason, false);
        }
        let frame =
            match journal.next_head(&state, if hook { 2 * 1024 * 1024 } else { u64::MAX })? {
                Next::Record(frame) => frame,
                Next::Fragment { end, bytes } if !hook => {
                    let path = journal
                        .dir
                        .join(format!("fragment-{}-{}", state.incarnation, state.offset));
                    replace(&path, &bytes)?;
                    advance(&mut state, end);
                    journal.save(&state)?;
                    continue;
                }
                Next::End => {
                    if !state.pending.is_empty() {
                        return Err(invalid());
                    }
                    if !hook {
                        // Nothing is left here, so nothing is held.
                        if state.reason.is_some() {
                            let end = state.offset;
                            advance(&mut state, end);
                            journal.save(&state)?;
                        }
                        let nonempty = journal.has_body(&state)?;
                        if nonempty || journal.has_prepared_retirement(&state)? {
                            journal.retire(&mut state)?;
                        }
                    }
                    return Ok(());
                }
                Next::Fragment { .. } => return Ok(()),
            };
        let admission = match &frame.record {
            Record::Admission(admission) => admission,
            Record::Transfer(boundary) => {
                if !ours(&boundary.owner, route) {
                    return hold(journal, &mut state, "transfer owner is unresolved", false);
                }
                state.fingerprint = Some(boundary.to.clone());
                state.owner = Some(boundary.owner.clone());
                advance(&mut state, frame.position.end);
                journal.save(&state)?;
                continue;
            }
            Record::Header { .. } => return Err(invalid()),
        };
        // The server records the host from the User-Agent: a drainer sends as the host that
        // admitted the entry, and as a bare hook for an entry that recorded none.
        let identified;
        let client = match admission.agent.as_deref() {
            Some(agent) if !hook => {
                identified = self::client(spool, agent);
                &identified
            }
            _ => client,
        };
        if let Some(ticket) = state.pending.first().cloned() {
            if ticket.admission != admission.id || ticket.position != frame.position {
                return Err(invalid());
            }
            if let Some(stored) = journal.ticket_on_disk(ticket.number)? {
                if !same_ticket(&stored, &ticket) {
                    return Err(invalid());
                }
                if let Some(outcome) = stored.outcome {
                    if stored.sequence != ticket.sequence || stored.entry != ticket.entry {
                        return Err(invalid());
                    }
                    if outcome["result"] == UNSENT {
                        // The send never counted, so it may be made again.
                        state.pending[0].attempted = false;
                        state.pending[0].attempted_at = None;
                        journal.save(&state)?;
                        journal.sync_ticket(&state.pending[0])?;
                    } else {
                        finish(journal, &mut state, admission, &ticket, outcome)?;
                        continue;
                    }
                }
            } else {
                journal.sync_ticket(&ticket)?;
            }
        }
        if !admission_allowed(spool, admission, route, &state)? {
            // Another config file's own token: its drainer sends this, so it is not held here.
            if spool.other_tokens().contains(&admission.fingerprint) {
                return Ok(());
            }
            let reason = refusal(spool, admission, route, &state)?;
            return hold(journal, &mut state, &reason, false);
        }
        if state
            .fingerprint
            .as_ref()
            .is_some_and(|old| old != &spool.fingerprint)
            && !hook
            && route.owner.device.is_some()
        {
            let from = state
                .fingerprint
                .replace(spool.fingerprint.clone())
                .ok_or_else(invalid)?;
            // An interrupted rebind finds its boundary already in the journal and reuses it.
            let mut written = false;
            journal.scan(&state, |frame| {
                if let Record::Transfer(found) = &frame.record {
                    written |= found.from == from && found.to == spool.fingerprint;
                }
            })?;
            if !written {
                journal.append(&Record::Transfer(Boundary {
                    from,
                    to: spool.fingerprint.clone(),
                    owner: route.owner.clone(),
                }))?;
            }
            if let Some(ticket) = state.pending.first_mut() {
                ticket.fingerprint.clone_from(&spool.fingerprint);
                journal.sync_ticket(ticket)?;
                fault("rebind");
            }
            journal.save(&state)?;
        }
        state.owner = Some(route.owner.clone());
        state.fingerprint = Some(spool.fingerprint.clone());

        if matches!(admission.kind, Kind::Probe | Kind::Observation) {
            let chain = state.chains.entry(admission.chain.clone()).or_default();
            if admission.kind == Kind::Probe {
                chain.probe = Some(admission.id.clone());
            } else {
                observe(chain, admission);
            }
            advance(&mut state, frame.position.end);
            journal.save(&state)?;
            continue;
        }

        if admission.kind == Kind::Checkpoint {
            if route.epoch.is_none() && !admission.body["chat"].is_null() {
                return hold(journal, &mut state, "chat requires ordered delivery", false);
            }
            drop(meta);
            let reply = client.post("/cairn-memory/session/checkpoint", &admission.body);
            let Some(_meta) = journal.metadata_lock()? else {
                return Ok(());
            };
            state = journal.checkpoint()?;
            match reply {
                Ok(reply)
                    if matches!(
                        reply["status"].as_str(),
                        Some("stored" | "unchanged" | "empty")
                    ) =>
                {
                    advance(&mut state, frame.position.end);
                    journal.save(&state)?;
                    continue;
                }
                Err(error) => return hold(journal, &mut state, request_error(error), true),
                Ok(_) => {
                    return hold(
                        journal,
                        &mut state,
                        "checkpoint outcome could not be verified",
                        true,
                    );
                }
            }
        }

        // A close not yet numbered may need nothing: its chain has had no capture since the last
        // end. One that may already have been sent is never sent again.
        if admission.kind == Kind::Close
            && state
                .pending
                .first()
                .is_none_or(|ticket| ticket.sequence.is_none())
        {
            if state
                .chains
                .get(&admission.chain)
                .is_some_and(|chain| chain.closed)
            {
                settle_close(journal, &mut state, admission, &frame)?;
                continue;
            }
            if state
                .pending
                .first()
                .map_or(admission.imported, |ticket| ticket.attempted)
            {
                if hook {
                    return Ok(());
                }
                drop(meta);
                let reason = "legacy attempt outcome is uncertain";
                if settle_ended_or_hold(client, route, journal, admission, &frame, reason)? {
                    continue;
                }
                return Ok(());
            }
        }

        if let Some(proof) = proof.as_deref() {
            let work = context(admission);
            if state.writer_epoch.is_none() {
                if hook {
                    return Ok(());
                }
                drop(meta);
                // A replaced device's stream moves to this one first; without one nothing changes.
                let claim = route
                    .replaced
                    .iter()
                    .try_for_each(|device| {
                        let moved = client.post(
                            TAKE_OVER,
                            &json!({
                                "session_id": journal.session, "installation_proof": proof,
                                "source_device_id": device
                            }),
                        );
                        fault("take-over");
                        match moved {
                            // Refused for good: there is nothing to move, and the claim decides.
                            Err(Error::Status { status, .. })
                                if (400..500).contains(&status) && status != 429 =>
                            {
                                Ok(())
                            }
                            moved => moved.map(drop),
                        }
                    })
                    .and_then(|()| {
                        client.post(
                            CLAIM,
                            &json!({
                                "session_id": journal.session, "installation_proof": proof,
                                "context": work
                            }),
                        )
                    });
                let Some(_meta) = journal.metadata_lock()? else {
                    return Ok(());
                };
                state = journal.checkpoint()?;
                match claim {
                    Ok(reply) => {
                        state.writer_epoch = reply["writer_epoch"].as_i64();
                        let Some(through) = reply["committed_through"].as_i64() else {
                            return Err(invalid());
                        };
                        if state.next_sequence.is_none() {
                            state.next_sequence = through.checked_add(1);
                        }
                        journal.save(&state)?;
                    }
                    Err(error) => return hold(journal, &mut state, request_error(error), true),
                }
                continue;
            }
            let epoch = state.writer_epoch.ok_or_else(invalid)?;
            let mut ticket;
            // A close ticket without its body (an interrupted writer's) is bound like a new one.
            let meta = if state.pending.is_empty()
                || admission.kind == Kind::Close && state.pending[0].entry.is_none()
            {
                let mut body = admission.body.clone();
                let mut metadata = Some(meta);
                if admission.kind == Kind::Close {
                    let mut unbound = None;
                    let mut chain = state.chains.get(&admission.chain).cloned();
                    if !hook && let Some(chain) = &mut chain {
                        journal.scan(&state, |frame| {
                            if let Record::Admission(observation) = &frame.record
                                && observation.kind == Kind::Observation
                                && observation.chain == admission.chain
                            {
                                observe(chain, observation);
                            }
                        })?;
                    }
                    // The chat must still match; a moved session ends from another project.
                    let chain = chain.filter(|chain| chain.scope["chat"] == work["chat"]);
                    if let Some(chain) = chain {
                        let observed = chain.observed.as_ref().unwrap_or(&Value::Null);
                        if let Some(witness) = chain.witness {
                            if hook {
                                return Ok(());
                            }
                            drop(metadata.take());
                            let reply = client.post("/cairn-memory/hook-events/bind-close", &json!({
                                "session_id":journal.session, "writer_epoch":epoch, "installation_proof":proof,
                                "callback_chain":admission.chain, "capture_transport_id":witness.transport,
                                "capture_digest":witness.digest,
                                "context": if witness.context.is_null() { &work } else { &witness.context }
                            }));
                            metadata = journal.metadata_lock()?;
                            if metadata.is_none() {
                                return Ok(());
                            }
                            state = journal.checkpoint()?;
                            match reply {
                                Ok(reply)
                                    if reply["generation"].as_i64() == Some(witness.generation) =>
                                {
                                    body["generation"] = reply["generation"].clone();
                                    body["project_id"] = reply["project_id"].clone();
                                }
                                Ok(_) => {
                                    unbound = Some(
                                        "the server cannot verify the capture receipt that binds this close",
                                    );
                                }
                                Err(error) => unbound = Some(request_error(error)),
                            }
                        }
                        // What was observed names the project of the run it observed.
                        if body["generation"].is_null()
                            && let Some(generation) = observed["generation"].as_i64()
                        {
                            body["generation"] = json!(generation);
                            body["project_id"] = chain.scope["project_id"].clone();
                        }
                        if body["generation"].is_null()
                            && !chain.legacy_fresh
                            && let Some(observation) = observed["no_session_observation"].as_str()
                        {
                            body["no_session_observation"] = json!(observation);
                            body["project_id"] = chain.scope["project_id"].clone();
                        }
                    }
                    if unbound.is_none()
                        && body["generation"].is_null()
                        && body["no_session_observation"].is_null()
                    {
                        unbound = Some("close has no proven run or no-session observation");
                    }
                    if let Some(reason) = unbound {
                        if hook {
                            return Ok(());
                        }
                        drop(metadata);
                        if settle_ended_or_hold(client, route, journal, admission, &frame, reason)?
                        {
                            continue;
                        }
                        return Ok(());
                    }
                }
                let meta = metadata.ok_or_else(invalid)?;
                // The ticket and its binding become durable together, before a wire number.
                if state.pending.is_empty() {
                    journal.publish(
                        &mut state,
                        &frame,
                        admission,
                        spool.fingerprint.clone(),
                        Some(entry(admission, body)),
                    )?;
                    ticket = state.pending[0].clone();
                } else {
                    ticket = state.pending[0].clone();
                    journal.freeze_entry(&mut ticket, entry(admission, body))?;
                    state.pending[0] = ticket.clone();
                    journal.save(&state)?;
                }
                meta
            } else {
                ticket = state.pending[0].clone();
                if ticket.entry.is_none() {
                    journal.freeze_entry(&mut ticket, entry(admission, admission.body.clone()))?;
                    // The checkpoint records it too, before anything can settle the ticket.
                    state.pending[0] = ticket.clone();
                    journal.save(&state)?;
                }
                meta
            };
            // Sent once before and never confirmed: the server applies it only if it cannot
            // have arrived. A server without that operation only says whether it has it.
            if ticket.attempted && (hook || unsupported || admission.kind == Kind::Close) {
                if hook && admission.kind == Kind::Capture {
                    return Ok(());
                }
                if admission.kind == Kind::Close {
                    return hold(
                        journal,
                        &mut state,
                        "legacy attempt outcome is uncertain",
                        true,
                    );
                }
                drop(meta);
                let reply = client.post("/cairn-memory/hook-events/reconcile-legacy", &json!({
                    "session_id":journal.session, "writer_epoch":epoch, "installation_proof": proof,
                    "capture": admission.body
                }));
                let Some(_meta) = journal.metadata_lock()? else {
                    return Ok(());
                };
                state = journal.checkpoint()?;
                return match reply {
                    Ok(mut answer) if answer["result"] == "duplicate" => {
                        answer["reconciled"] = json!(true);
                        finish(journal, &mut state, admission, &ticket, answer)
                    }
                    _ => hold(
                        journal,
                        &mut state,
                        "legacy capture outcome is uncertain",
                        true,
                    ),
                };
            }
            let unproven = ticket.attempted;
            let limit = if unproven {
                1
            } else {
                state
                    .ceiling
                    .unwrap_or(route.max_entries)
                    .min(route.max_entries)
            };
            let mut candidates = Vec::<(Admission, Ticket)>::new();
            let mut entries = Vec::<Value>::new();
            let mut report = json!({});
            let health = spool.add_health(&mut report);
            let Some(mut sequence) = ticket.sequence.or(state.next_sequence) else {
                return Err(invalid());
            };
            ticket.sequence = Some(sequence);
            let mut wire = wire_entry(&ticket)?;
            // Beside the entry, not in it: the receipt digest covers the entry, and a later try
            // with another age must still match it.
            if unproven && let Some(age) = resend_age(admission, &ticket) {
                wire["first_send_age"] = json!(age);
            }
            entries.push(wire);
            let mut size = request_size(&journal.session, epoch, proof, &entries, &report)?;
            if size > route.max_bytes {
                return hold(
                    journal,
                    &mut state,
                    "standalone entry exceeds the server limit",
                    false,
                );
            }
            state.pending[0] = ticket.clone();
            candidates.push((admission.clone(), ticket));
            if admission.kind == Kind::Capture && !hook && limit > 1 {
                for successor in journal.successors(&state, frame.position.end, limit - 1)? {
                    let Record::Admission(next) = &successor.record else {
                        break;
                    };
                    if next.kind != Kind::Capture
                        || next.imported
                        || !admission_allowed(spool, next, route, &state)?
                    {
                        break;
                    }
                    sequence = sequence.checked_add(1).ok_or_else(invalid)?;
                    let index = candidates.len();
                    let wire = entry(next, next.body.clone());
                    let existing = state.pending.get(index).cloned();
                    if let Some(previous) = &existing
                        && (previous.position != successor.position
                            || previous.admission != next.id
                            || previous.sequence.is_some_and(|prior| prior != sequence))
                    {
                        return Err(invalid());
                    }
                    let addition =
                        json!({"sequence":sequence, "transport_id":next.id, "entry":wire});
                    size += serde_json::to_vec(&addition)
                        .map_err(io::Error::other)?
                        .len()
                        + 1;
                    if size > route.max_bytes {
                        break;
                    }
                    if existing.is_none() {
                        journal.publish(
                            &mut state,
                            &successor,
                            next,
                            spool.fingerprint.clone(),
                            Some(wire.clone()),
                        )?;
                    }
                    let mapped = &mut state.pending[index];
                    mapped.sequence = Some(sequence);
                    journal.freeze_entry(mapped, wire)?;
                    candidates.push((next.clone(), mapped.clone()));
                    entries.push(addition);
                }
            }
            journal.save(&state)?;
            let request = events_body(&journal.session, epoch, proof, &entries, &report);
            drop(meta);
            let reply = client.post(if unproven { APPLY_LEGACY } else { EVENTS }, &request);
            let Some(_meta) = journal.metadata_lock()? else {
                return Ok(());
            };
            state = journal.checkpoint()?;
            match reply {
                Ok(answer) => {
                    spool.clear_health(health);
                    let mut committed = 0;
                    let through = answer["committed_through"].as_i64();
                    for ((admitted, mapped), outcome) in candidates
                        .iter()
                        .zip(answer["outcomes"].as_array().into_iter().flatten())
                    {
                        let current = state.pending.first().ok_or_else(invalid)?;
                        if !same_ticket(current, mapped)
                            || current.sequence != mapped.sequence
                            || current.entry != mapped.entry
                        {
                            return Err(invalid());
                        }
                        if mapped.sequence != outcome["sequence"].as_i64()
                            || through.is_none_or(|through| {
                                mapped.sequence.is_none_or(|sequence| sequence > through)
                            })
                            || !matches!(
                                outcome["result"].as_str(),
                                Some("captured" | "duplicate" | "closed" | "no_op")
                            )
                        {
                            break;
                        }
                        let mut outcome = outcome.clone();
                        if unproven {
                            outcome["reconciled"] = json!(true);
                        }
                        finish(journal, &mut state, admitted, mapped, outcome)?;
                        committed += 1;
                    }
                    if committed < candidates.len() {
                        if admission.kind == Kind::Close
                            && !hook
                            && matches!(
                                answer["blocked"]["reason"].as_str(),
                                Some("unresolved_close" | "scope_denied")
                            )
                        {
                            drop(_meta);
                            let reason = reason(&answer);
                            if settle_ended_or_hold(
                                client, route, journal, admission, &frame, reason,
                            )? {
                                continue;
                            }
                            return Ok(());
                        }
                        return hold(journal, &mut state, reason(&answer), true);
                    }
                }
                Err(error) => {
                    match error {
                        // Nothing was numbered there: ask the older way instead.
                        Error::Status { status: 404, .. } if unproven => {
                            unsupported = true;
                            state.pending[0].sequence = None;
                            journal.save(&state)?;
                            continue;
                        }
                        Error::Status { status: 409, .. } => state.writer_epoch = None,
                        Error::Status {
                            status: 400 | 413 | 422,
                            ..
                        } if candidates.len() > 1 => {
                            state.ceiling = Some(candidates.len().div_ceil(2));
                            journal.save(&state)?;
                            continue;
                        }
                        _ => (),
                    }
                    return hold(journal, &mut state, request_error(error), true);
                }
            }
        } else {
            if state.writer_epoch.is_some()
                || state.pending.iter().any(|ticket| ticket.sequence.is_some())
            {
                return hold(
                    journal,
                    &mut state,
                    "ordered work is waiting for its server",
                    true,
                );
            }
            if !context(admission)["chat"].is_null() {
                return hold(journal, &mut state, "chat requires ordered delivery", false);
            }
            // The released close names no project, so only the chat has to match.
            if admission.kind == Kind::Close
                && !state.chains.get(&admission.chain).is_some_and(|chain| {
                    chain.legacy_fresh && chain.scope["chat"] == context(admission)["chat"]
                })
            {
                if hook {
                    return Ok(());
                }
                drop(meta);
                let reason = "legacy close has no proven fresh capture";
                if settle_ended_or_hold(client, route, journal, admission, &frame, reason)? {
                    continue;
                }
                return Ok(());
            }
            if state.pending.is_empty() {
                journal.publish(
                    &mut state,
                    &frame,
                    admission,
                    spool.fingerprint.clone(),
                    None,
                )?;
            }
            let mut ticket = state.pending[0].clone();
            // Unconfirmed: an earlier try may have arrived.
            let first = !ticket.attempted;
            if !first && resend_age(admission, &ticket).is_none() {
                return hold(
                    journal,
                    &mut state,
                    "legacy attempt outcome is uncertain",
                    false,
                );
            }
            // An answer that does not come leaves the send unconfirmed: a hook sends only what it
            // can wait for, and leaves the rest to the drainer.
            if hook && !super::super::budget::fits(request_timeout()) {
                return Ok(());
            }
            let path = if admission.kind == Kind::Capture {
                super::super::OBSERVE
            } else {
                super::super::SESSION_END
            };
            let mut body = admission.body.clone();
            let mut health = None;
            if path == super::super::SESSION_END {
                let close = body.as_object_mut().ok_or_else(invalid)?;
                // The released close body names only the session, chat and nudge fields.
                for field in ["close_id", "_context", "project_id"] {
                    close.remove(field);
                }
            } else {
                health = spool.add_health(&mut body);
            }
            let wire = serde_json::to_string(&body).map_err(io::Error::other)?;
            ticket.attempted = true;
            if first {
                ticket.attempted_at = Some(now());
            }
            ticket.legacy_digest = Some(sha256_hex(&[&journal.session, &wire]));
            state.pending[0] = ticket.clone();
            journal.save(&state)?;
            drop(meta);
            let (reply, code, unsent) = client.post_with_code(path, &body);
            super::fault("legacy-sent");
            // Nothing was sent, or every release refuses a bad credential before it writes. After
            // an earlier try neither says whether that one arrived.
            let refused = matches!(reply, Err(Error::Status { status: 401, .. }));
            let uncounted = first && (unsent || refused);
            let settled = match &reply {
                Ok(answer)
                    if path == super::super::SESSION_END
                        && matches!(answer["status"].as_str(), Some("queued" | "empty")) =>
                {
                    Some("closed")
                }
                Ok(answer)
                    if answer["event_id"] == admission.body["event_id"]
                        && answer["accepted"] == true =>
                {
                    answer["duplicate"]
                        .as_bool()
                        .map(|seen| if seen { "duplicate" } else { "captured" })
                }
                _ => None,
            };
            // What the answer says goes into the ticket before the lock is asked for, which another
            // hook of this session may hold: whoever comes next then acts on it.
            if let Some(result) = settled.or(uncounted.then_some(UNSENT)) {
                let mut answered = ticket.clone();
                answered.outcome = Some(json!({"result":result}));
                journal.sync_ticket(&answered)?;
            }
            if let Some(result) = settled {
                spool.clear_health(health);
                let Some(_meta) = journal.metadata_lock()? else {
                    return Ok(());
                };
                state = journal.checkpoint()?;
                finish(
                    journal,
                    &mut state,
                    admission,
                    &ticket,
                    json!({"result":result}),
                )?;
                continue;
            }
            let Some(_meta) = journal.metadata_lock()? else {
                return Ok(());
            };
            state = journal.checkpoint()?;
            if uncounted {
                state.pending[0].attempted = false;
                state.pending[0].attempted_at = None;
            }
            if refused && code.as_deref() == Some("ordered_writer_required") {
                if let Ok((refreshed, true)) = negotiate(spool, client) {
                    replace(
                        &spool.dir.join("owners").join(&spool.fingerprint),
                        &refreshed,
                    )?;
                    return hold(
                        journal,
                        &mut state,
                        "legacy writer is fenced; ordered binding required",
                        false,
                    );
                }
                return hold(
                    journal,
                    &mut state,
                    "legacy fence evidence needs authenticated refresh",
                    true,
                );
            }
            if let Err(error) = &reply {
                spool.failure(error);
            }
            let reason = match reply {
                _ if unsent => "the server cannot be reached",
                Err(error) if refused => request_error(error),
                _ => "legacy attempt outcome is uncertain",
            };
            return hold(journal, &mut state, reason, true);
        }
    }
    Ok(())
}

/// `health` holds the fields that report this hook's own state.
fn events_body(session: &str, epoch: i64, proof: &str, entries: &[Value], health: &Value) -> Value {
    let mut body = health.clone();
    body["session_id"] = json!(session);
    body["writer_epoch"] = json!(epoch);
    body["installation_proof"] = json!(proof);
    body["entries"] = json!(entries);
    body
}

fn request_size(
    session: &str,
    epoch: i64,
    proof: &str,
    entries: &[Value],
    health: &Value,
) -> io::Result<usize> {
    serde_json::to_vec(&events_body(session, epoch, proof, entries, health))
        .map(|body| body.len())
        .map_err(io::Error::other)
}

fn wire_entry(ticket: &Ticket) -> io::Result<Value> {
    Ok(json!({
        "sequence":ticket.sequence.ok_or_else(invalid)?,
        "transport_id":ticket.admission,
        "entry":ticket.entry.as_ref().ok_or_else(invalid)?
    }))
}

fn entry(admission: &Admission, mut body: Value) -> Value {
    if admission.kind == Kind::Close
        && let Some(close) = body.as_object_mut()
    {
        close.remove("_context");
    }
    body["callback_chain"] = json!(admission.chain);
    json!({
        "version":1,
        "kind": if admission.kind == Kind::Capture { "capture" } else { "close" },
        "body":body
    })
}

fn reason(reply: &Value) -> &'static str {
    match reply["blocked"]["reason"].as_str() {
        Some("scope_denied") => "session scope denied",
        Some("sequence_gap") => "server prefix and local sequence disagree",
        Some("identity_conflict" | "business_conflict") => {
            "entry identity conflicts with the server"
        }
        Some("invalid_entry") => "entry validation failed",
        Some("unresolved_close") => "server could not verify the close binding",
        Some("uncertain") => "legacy capture outcome is uncertain",
        _ => "ordered outcome could not be verified",
    }
}
