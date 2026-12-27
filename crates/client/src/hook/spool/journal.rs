//! Admission order lives in the append offsets. A ticket is disposable until its wire
//! assignment is checkpointed. Replay must keep that assignment through retry and handoff.

use super::{fault, read, replace, sync_dir};
use crate::create_private_dir;
use cairn_core::id::{hex, new_id, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const START: u8 = 0x1e;
const END: u8 = 0x1f;
const HEADER: usize = 1 + 16 + 64;

pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "journal evidence requires recovery",
    )
}

pub(super) fn private_options() -> OpenOptions {
    #[cfg(unix)]
    {
        let mut options = OpenOptions::new();
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
    }
    #[cfg(not(unix))]
    OpenOptions::new()
}

pub(super) fn lock(path: &Path) -> io::Result<Option<File>> {
    let file = private_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub(super) struct Owner {
    pub person: String,
    pub device: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Admission {
    pub id: String,
    pub fingerprint: String,
    pub chain: String,
    pub at: u64,
    pub kind: Kind,
    pub body: Value,
    #[serde(default)]
    pub imported: bool,
    /// The host that admitted it, so the drainer identifies as that host; frames written before
    /// this field, and imports, have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Capture,
    Close,
    Observation,
    Probe,
    Checkpoint,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Boundary {
    pub from: String,
    pub to: String,
    pub owner: Owner,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "record", rename_all = "snake_case")]
pub(super) enum Record {
    Header {
        session: String,
        incarnation: String,
        version: u8,
    },
    Admission(Admission),
    Transfer(Boundary),
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub(super) struct Position {
    pub start: u64,
    pub end: u64,
    pub digest: String,
}

pub(super) struct Frame {
    pub position: Position,
    pub record: Record,
}

pub(super) enum Next {
    Record(Frame),
    Fragment { end: u64, bytes: Vec<u8> },
    End,
}

fn encode(record: &Record) -> io::Result<Vec<u8>> {
    let body = serde_json::to_vec(record).map_err(io::Error::other)?;
    let hash = Sha256::digest(&body);
    let mut bytes = Vec::with_capacity(HEADER + body.len() + 1);
    bytes.push(START);
    write!(bytes, "{:016x}{}", body.len(), hex(&hash))?;
    bytes.extend(body);
    bytes.push(END);
    Ok(bytes)
}

fn frame(bytes: &[u8], start: u64) -> io::Result<Option<Frame>> {
    if bytes.first() != Some(&START) {
        return Err(invalid());
    }
    let header = &bytes[1..bytes.len().min(HEADER)];
    if !header.iter().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    if bytes.len() < HEADER {
        return Ok(None);
    }
    let length = usize::from_str_radix(
        std::str::from_utf8(&header[..16]).map_err(|_| invalid())?,
        16,
    )
    .map_err(|_| invalid())?;
    let end = HEADER.checked_add(length).ok_or_else(invalid)?;
    if bytes.len() <= end {
        if bytes.contains(&END) {
            return Err(invalid());
        }
        return Ok(None);
    }
    if bytes[end] != END {
        return Err(invalid());
    }
    let body = &bytes[HEADER..end];
    let digest = hex(&Sha256::digest(body));
    if digest.as_bytes() != &header[16..] {
        return Err(invalid());
    }
    let record = serde_json::from_slice(body).map_err(|_| invalid())?;
    Ok(Some(Frame {
        position: Position {
            start,
            end: start + end as u64 + 1,
            digest,
        },
        record,
    }))
}

// A new start is recognizable even if the previous write stopped inside its header.
// A malformed full frame is never treated as a short write.
fn next(bytes: &[u8], offset: u64, frozen: bool) -> io::Result<Next> {
    if bytes.is_empty() {
        return Ok(Next::End);
    }
    let boundary = bytes[1..]
        .iter()
        .position(|byte| *byte == START)
        .map(|index| index + 1);
    let candidate = &bytes[..boundary.unwrap_or(bytes.len())];
    if let Some(frame) = frame(candidate, offset)? {
        if frame.position.end != offset + candidate.len() as u64 {
            return Err(invalid());
        }
        return Ok(Next::Record(frame));
    }
    if !frozen && boundary.is_none() {
        return Ok(Next::End);
    }
    // Only the last start can still be a write in progress: with another one after it, the next
    // write is torn too, and its turn comes after this one.
    if let Some(boundary) = boundary
        && !bytes[boundary + 1..].contains(&START)
        && frame(&bytes[boundary..], offset + boundary as u64)?.is_none()
    {
        return Ok(Next::End);
    }
    Ok(Next::Fragment {
        end: offset + candidate.len() as u64,
        bytes: candidate.to_vec(),
    })
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Chain {
    pub scope: Value,
    pub observed: Option<Value>,
    pub probe: Option<String>,
    pub witness: Option<Witness>,
    pub legacy_fresh: bool,
    pub closed: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Witness {
    pub transport: String,
    pub digest: String,
    pub generation: i64,
    /// The captured request's context: binding stays strict about its project.
    #[serde(default)]
    pub context: Value,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Ticket {
    pub number: u64,
    pub position: Position,
    pub admission: String,
    pub fingerprint: String,
    pub sequence: Option<i64>,
    #[serde(skip)]
    pub entry: Option<Value>,
    pub entry_digest: Option<String>,
    pub attempted: bool,
    /// When an old server was first sent this, while that send is unconfirmed.
    #[serde(default)]
    pub attempted_at: Option<u64>,
    pub legacy_digest: Option<String>,
    pub outcome: Option<Value>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Checkpoint {
    pub incarnation: String,
    pub offset: u64,
    pub ticket: u64,
    pub next_sequence: Option<i64>,
    pub acknowledged_through: i64,
    pub acknowledge_scope: Option<Value>,
    pub writer_epoch: Option<i64>,
    pub pending: Vec<Ticket>,
    pub chains: std::collections::BTreeMap<String, Chain>,
    pub owner: Option<Owner>,
    pub fingerprint: Option<String>,
    pub ceiling: Option<usize>,
    pub reason: Option<String>,
    pub retry_at: u64,
    pub retry_count: u8,
}

#[derive(Deserialize, Serialize)]
struct Redirect {
    old: String,
    new: String,
}

#[derive(Clone)]
pub(super) struct Journal {
    pub dir: PathBuf,
    pub session: String,
}

impl Journal {
    pub fn new(parent: &Path, session: &str) -> Self {
        Self {
            dir: parent.join(sha256_hex(&[session])),
            session: session.to_owned(),
        }
    }

    pub fn open(dir: PathBuf) -> io::Result<Self> {
        let initial: String = read(&dir.join("initial"))?;
        let checkpoint: Option<Checkpoint> = super::optional(&dir.join("checkpoint"))?;
        let incarnation = checkpoint.map_or(initial, |state| state.incarnation);
        let file = File::open(dir.join(format!("{incarnation}.journal")))?;
        let session = Self::header(file, &incarnation)?.0;
        if dir.file_name().and_then(|name| name.to_str()) != Some(&sha256_hex(&[&session])) {
            return Err(invalid());
        }
        Ok(Self { dir, session })
    }

    pub(super) fn log(&self, incarnation: &str) -> PathBuf {
        self.dir.join(format!("{incarnation}.journal"))
    }

    fn pins(&self, incarnation: &str) -> PathBuf {
        self.dir.join(format!("{incarnation}.writers"))
    }

    fn create_incarnation(&self) -> io::Result<String> {
        let incarnation = new_id("journal");
        let mut file = private_options()
            .write(true)
            .create_new(true)
            .open(self.log(&incarnation))?;
        let bytes = encode(&Record::Header {
            session: self.session.clone(),
            incarnation: incarnation.clone(),
            version: 1,
        })?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        create_private_dir(&self.pins(&incarnation))?;
        sync_dir(&self.dir)?;
        Ok(incarnation)
    }

    fn initial(&self) -> io::Result<String> {
        let path = self.dir.join("initial");
        if let Some(initial) = super::optional(&path)? {
            return Ok(initial);
        }
        create_private_dir(&self.dir)?;
        sync_dir(self.dir.parent().ok_or_else(invalid)?)?;
        let id = self.create_incarnation()?;
        let candidate = self.dir.join(format!("{id}.initial"));
        replace(&candidate, &id)?;
        let published = fs::hard_link(&candidate, &path);
        fs::remove_file(candidate)?;
        match published {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                fs::remove_dir(self.pins(&id))?;
                fs::remove_file(self.log(&id))?;
            }
            Err(error) => return Err(error),
        }
        sync_dir(&self.dir)?;
        read(&path)
    }

    fn header(file: File, expected: &str) -> io::Result<(String, u64)> {
        let mut prefix = Vec::with_capacity(512);
        file.take(512).read_to_end(&mut prefix)?;
        let end = prefix
            .iter()
            .position(|byte| *byte == END)
            .ok_or_else(invalid)?;
        match frame(&prefix[..=end], 0)?.ok_or_else(invalid)? {
            Frame {
                position,
                record:
                    Record::Header {
                        session,
                        incarnation,
                        version: 1,
                    },
            } if incarnation == expected => Ok((session, position.end)),
            _ => Err(invalid()),
        }
    }

    pub fn checkpoint(&self) -> io::Result<Checkpoint> {
        if let Some(mut checkpoint) = super::optional::<Checkpoint>(&self.dir.join("checkpoint"))? {
            for ticket in &mut checkpoint.pending {
                self.load_wire(ticket)?;
            }
            return Ok(checkpoint);
        }
        let incarnation = self.initial()?;
        let (session, offset) = Self::header(File::open(self.log(&incarnation))?, &incarnation)?;
        if session != self.session {
            return Err(invalid());
        }
        Ok(Checkpoint {
            incarnation,
            offset,
            ticket: 1,
            ..Checkpoint::default()
        })
    }

    pub fn save(&self, checkpoint: &Checkpoint) -> io::Result<()> {
        for ticket in &checkpoint.pending {
            self.verify_wire(ticket)?;
        }
        replace(&self.dir.join("checkpoint"), checkpoint)
    }

    fn wire_path(&self, ticket: &Ticket) -> PathBuf {
        self.dir.join(format!("wire-{}", ticket.number))
    }

    pub fn freeze_entry(&self, ticket: &mut Ticket, entry: Value) -> io::Result<()> {
        let raw = serde_json::to_string(&entry).map_err(io::Error::other)?;
        let digest = sha256_hex(&[&self.session, &raw]);
        let path = self.wire_path(ticket);
        if super::optional::<Value>(&path)?.as_ref() == Some(&entry) {
            sync_dir(&self.dir)?;
        } else {
            // A file no ticket records is left by a writer killed before it wrote the ticket.
            let stored = self.dir.join(format!("ticket-{}", ticket.number));
            if path.try_exists()?
                && super::optional::<Ticket>(&stored)?
                    .is_some_and(|stored| stored.entry_digest.is_some())
            {
                return Err(invalid());
            }
            replace(&path, &entry)?;
        }
        ticket.entry_digest = Some(digest);
        ticket.entry = Some(entry);
        Ok(())
    }

    fn verify_wire(&self, ticket: &Ticket) -> io::Result<()> {
        if let Some(entry) = &ticket.entry {
            let raw = serde_json::to_string(entry).map_err(io::Error::other)?;
            if ticket.entry_digest.as_ref() != Some(&sha256_hex(&[&self.session, &raw])) {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn load_wire(&self, ticket: &mut Ticket) -> io::Result<()> {
        if ticket.entry_digest.is_some() {
            ticket.entry = Some(read(&self.wire_path(ticket))?);
            self.verify_wire(ticket)?;
        }
        Ok(())
    }

    pub fn replay_lock(&self) -> io::Result<Option<File>> {
        lock(&self.dir.join("replay.lock"))
    }

    pub fn metadata_lock(&self) -> io::Result<Option<File>> {
        lock(&self.dir.join("metadata.lock"))
    }

    /// Whether a retirement explains that `incarnation` has no writers folder: the redirect names
    /// it as the old one, or the checkpoint moved past it.
    fn retired(&self, incarnation: &str) -> io::Result<bool> {
        if let Some(redirect) = super::optional::<Redirect>(&self.dir.join("redirect"))?
            && (redirect.old == incarnation || redirect.new == incarnation)
        {
            return Ok(redirect.old == incarnation);
        }
        Ok(super::optional::<Checkpoint>(&self.dir.join("checkpoint"))?
            .is_some_and(|state| state.incarnation != incarnation))
    }

    pub fn append(&self, record: &Record) -> io::Result<()> {
        let bytes = encode(record)?;
        // How long a drainer is waited for where only the replay lock lets the append go on.
        let patience = Instant::now() + super::super::budget::local(Duration::from_secs(1));
        loop {
            let current = match super::optional::<Checkpoint>(&self.dir.join("checkpoint"))? {
                Some(state) => state.incarnation,
                None => self.initial()?,
            };
            let incarnation = match super::optional::<Redirect>(&self.dir.join("redirect"))? {
                Some(redirect)
                    if redirect.old == current && !self.pins(&current).try_exists()? =>
                {
                    sync_dir(&self.dir)?;
                    redirect.new
                }
                _ => current,
            };
            let pin = self.pins(&incarnation).join(new_id("pin"));
            let file = match private_options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&pin)
            {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // Taken before the look: a retirement runs under this lock.
                    let replay = self.replay_lock()?;
                    if !self.retired(&incarnation)? {
                        // The folder was removed from outside, so a retry alone never ends.
                        if replay.is_none() && Instant::now() < patience {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                        if replay.is_none() || !self.log(&incarnation).try_exists()? {
                            return Err(error);
                        }
                        create_private_dir(&self.pins(&incarnation))?;
                        sync_dir(&self.dir)?;
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            match file.try_lock() {
                Ok(()) if pin.is_file() => (),
                Ok(()) | Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(error)) => return Err(error),
            }
            let pin_guard = Pin { path: pin, file };
            let mut journal = private_options()
                .append(true)
                .open(self.log(&incarnation))?;
            fault("pin");
            if cfg!(debug_assertions)
                && matches!(
                    std::env::var("CAIRN_TEST_OUTBOX_FAULT").as_deref(),
                    Ok("short" | "short-pause")
                )
            {
                journal.write_all(&bytes[..HEADER / 2])?;
                journal.sync_all()?;
                fault("short");
                super::barrier("short-pause")?;
            }
            super::barrier("pin-pause")?;
            loop {
                match journal.write(&bytes) {
                    Ok(written) if written == bytes.len() => break,
                    Ok(_) => {
                        journal.sync_all()?;
                        eprintln!(
                            "cairn hook: journal append was incomplete; retrying at the tail"
                        );
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
            journal.sync_all()?;
            drop(journal);
            drop(pin_guard);
            self.mark_unread();
            return Ok(());
        }
    }

    /// This journal's entry in the list of journals that may hold unread frames. The hook's backlog
    /// check reads that list, so sessions long finished cost it nothing.
    fn unread_mark(&self) -> Option<PathBuf> {
        let root = self.dir.parent()?;
        let name = format!(
            "{}.{}",
            root.file_name()?.to_str()?,
            self.dir.file_name()?.to_str()?
        );
        Some(root.parent()?.join("unread").join(name))
    }

    /// The list only feeds the warning, so a mark that cannot be written is not an error.
    fn mark_unread(&self) {
        if let Some(mark) = self.unread_mark()
            && !mark.exists()
            && let Some(list) = mark.parent()
            && super::create_tree(list).is_ok()
        {
            let _ = private_options().write(true).create(true).open(mark);
        }
    }

    /// Takes a journal with nothing left to read off the list. Writers append before they mark, so
    /// looking again after the removal cannot lose one.
    pub fn unmark_if_read(&self) {
        let unread = || {
            self.checkpoint()
                .and_then(|state| self.has_pending(&state))
                .unwrap_or(true)
        };
        if let Some(mark) = self.unread_mark()
            && mark.exists()
            && !unread()
            && fs::remove_file(mark).is_ok()
            && unread()
        {
            self.mark_unread();
        }
    }

    /// The bytes this journal holds past its checkpoint: more than its waiting frames where no
    /// checkpoint says how far it was read, never fewer.
    pub fn unread_bytes(dir: &Path) -> io::Result<u64> {
        let read = super::optional::<Checkpoint>(&dir.join("checkpoint"))
            .ok()
            .flatten()
            .map_or(0, |state| state.offset);
        let mut bytes = 0_u64;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.path().extension().is_some_and(|end| end == "journal") {
                bytes = bytes.saturating_add(entry.metadata()?.len());
            }
        }
        Ok(bytes.saturating_sub(read))
    }

    pub fn read_from(&self, checkpoint: &Checkpoint) -> io::Result<Vec<u8>> {
        self.read_prefix(checkpoint, u64::MAX)
    }

    fn read_prefix(&self, checkpoint: &Checkpoint, limit: u64) -> io::Result<Vec<u8>> {
        let path = self.log(&checkpoint.incarnation);
        // Windows needs write access to flush the journal. Append access suffices without
        // allowing overwrites, and this handle only reads and flushes.
        #[cfg(windows)]
        let mut file = OpenOptions::new().read(true).append(true).open(path)?;
        #[cfg(not(windows))]
        let mut file = File::open(path)?;
        let (session, header_end) = Self::header(file.try_clone()?, &checkpoint.incarnation)?;
        if session != self.session
            || checkpoint.offset < header_end
            || file.metadata()?.len() < checkpoint.offset
        {
            return Err(invalid());
        }
        let length = (file.metadata()?.len() - checkpoint.offset).min(limit);
        file.sync_all()?;
        file.seek(SeekFrom::Start(checkpoint.offset))?;
        let mut bytes = Vec::new();
        file.take(length).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != length {
            return Err(invalid());
        }
        Ok(bytes)
    }

    pub fn publish(
        &self,
        checkpoint: &mut Checkpoint,
        frame: &Frame,
        admission: &Admission,
        fingerprint: String,
        entry: Option<Value>,
    ) -> io::Result<()> {
        let number = checkpoint.ticket + checkpoint.pending.len() as u64;
        let path = self.dir.join(format!("ticket-{number}"));
        let mut ticket = Ticket {
            number,
            position: frame.position.clone(),
            admission: admission.id.clone(),
            fingerprint,
            sequence: None,
            entry: None,
            entry_digest: None,
            attempted: admission.imported,
            attempted_at: None,
            legacy_digest: None,
            outcome: None,
        };
        fault("stage");
        if let Some(entry) = entry {
            self.freeze_entry(&mut ticket, entry)?;
        }
        // A writer killed before it saved the checkpoint leaves its ticket, with or without the
        // frozen entry: whichever writer comes next finishes that one.
        if let Some(found) = self.ticket_on_disk(number)? {
            if found.number != number
                || found.admission != ticket.admission
                || found.position != ticket.position
                || found.entry.is_some() && ticket.entry.is_some() && found.entry != ticket.entry
                || found.sequence.is_some()
                || found.outcome.is_some()
            {
                return Err(invalid());
            }
            if found.entry.is_some() {
                ticket = found;
            } else if ticket.entry.is_some() {
                replace(&path, &ticket)?;
            }
            sync_dir(&self.dir)?;
        } else {
            replace(&path, &ticket)?;
        }
        let verified = self.ticket_on_disk(number)?.ok_or_else(invalid)?;
        if verified.position != ticket.position
            || verified.admission != ticket.admission
            || verified.entry_digest != ticket.entry_digest
        {
            return Err(invalid());
        }
        fault("ticket");
        checkpoint.pending.push(ticket);
        self.save(checkpoint)
    }

    pub fn sync_ticket(&self, ticket: &Ticket) -> io::Result<()> {
        self.verify_wire(ticket)?;
        replace(&self.dir.join(format!("ticket-{}", ticket.number)), ticket)
    }

    pub fn ticket_on_disk(&self, number: u64) -> io::Result<Option<Ticket>> {
        let mut ticket = super::optional::<Ticket>(&self.dir.join(format!("ticket-{number}")))?;
        if let Some(ticket) = &mut ticket {
            self.load_wire(ticket)?;
        }
        Ok(ticket)
    }

    pub fn forget_ticket(&self, number: u64) -> io::Result<()> {
        for path in [
            self.dir.join(format!("ticket-{number}")),
            self.dir.join(format!("wire-{number}")),
        ] {
            match fs::remove_file(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                result => result?,
            }
        }
        sync_dir(&self.dir)
    }

    pub fn try_publish(&self, cutoff: Instant) -> io::Result<()> {
        if Instant::now() >= cutoff {
            return Ok(());
        }
        let Some(_metadata) = self.metadata_lock()? else {
            return Ok(());
        };
        if Instant::now() >= cutoff {
            return Ok(());
        }
        let mut checkpoint = self.checkpoint()?;
        if !checkpoint.pending.is_empty() || Instant::now() >= cutoff {
            return Ok(());
        }
        if let Next::Record(frame) = self.next_head(&checkpoint, 2 * 1024 * 1024)?
            && let Record::Admission(admission) = &frame.record
            && admission.kind == Kind::Capture
            && Instant::now() < cutoff
        {
            let fingerprint = admission.fingerprint.clone();
            self.publish(&mut checkpoint, &frame, admission, fingerprint, None)?;
        }
        Ok(())
    }

    pub fn next_head(&self, checkpoint: &Checkpoint, limit: u64) -> io::Result<Next> {
        let bytes = self.read_prefix(checkpoint, limit)?;
        next(
            &bytes,
            checkpoint.offset,
            bytes.len() as u64 != limit && !self.pins(&checkpoint.incarnation).exists(),
        )
    }

    pub fn successors(
        &self,
        checkpoint: &Checkpoint,
        after: u64,
        limit: usize,
    ) -> io::Result<Vec<Frame>> {
        let bytes = self.read_from(checkpoint)?;
        let mut body = bytes
            .get((after - checkpoint.offset) as usize..)
            .ok_or_else(invalid)?;
        let mut offset = after;
        let mut frames = Vec::new();
        while !body.is_empty() && frames.len() < limit {
            let Ok(Next::Record(frame)) = next(body, offset, false) else {
                break;
            };
            body = &body[(frame.position.end - offset) as usize..];
            offset = frame.position.end;
            frames.push(frame);
        }
        Ok(frames)
    }

    pub fn scan(&self, checkpoint: &Checkpoint, mut visit: impl FnMut(&Frame)) -> io::Result<bool> {
        let bytes = self.read_from(checkpoint)?;
        let frozen = !self.pins(&checkpoint.incarnation).exists();
        let mut offset = checkpoint.offset;
        let mut body = bytes.as_slice();
        while !body.is_empty() {
            let end = match next(body, offset, frozen)? {
                Next::Record(frame) => {
                    visit(&frame);
                    frame.position.end
                }
                Next::Fragment { end, .. } => end,
                Next::End => return Ok(false),
            };
            body = &body[(end - offset) as usize..];
            offset = end;
        }
        if frozen
            && let Some(redirect) = super::optional::<Redirect>(&self.dir.join("redirect"))?
            && redirect.old == checkpoint.incarnation
        {
            let file = File::open(self.log(&redirect.new))?;
            let (_, offset) = Self::header(file, &redirect.new)?;
            let successor = Checkpoint {
                incarnation: redirect.new,
                offset,
                ..Checkpoint::default()
            };
            return self.scan(&successor, visit);
        }
        Ok(true)
    }

    pub fn has_pending(&self, state: &Checkpoint) -> io::Result<bool> {
        Ok(!state.pending.is_empty()
            || fs::metadata(self.log(&state.incarnation))?.len() > state.offset
            || self.has_prepared_retirement(state)?)
    }

    pub fn has_body(&self, checkpoint: &Checkpoint) -> io::Result<bool> {
        let file = File::open(self.log(&checkpoint.incarnation))?;
        let (_, end) = Self::header(file.try_clone()?, &checkpoint.incarnation)?;
        Ok(file.metadata()?.len() > end)
    }

    /// A routing record naming this incarnation is unfinished work: either the successor is not
    /// yet adopted (`old`) or the adopted checkpoint's cleanup was interrupted (`new`).
    pub fn has_prepared_retirement(&self, checkpoint: &Checkpoint) -> io::Result<bool> {
        Ok(
            super::optional::<Redirect>(&self.dir.join("redirect"))?.is_some_and(|redirect| {
                redirect.old == checkpoint.incarnation || redirect.new == checkpoint.incarnation
            }),
        )
    }

    pub fn retire(&self, checkpoint: &mut Checkpoint) -> io::Result<()> {
        let route_path = self.dir.join("redirect");
        let old = &checkpoint.incarnation;
        let redirect = super::optional::<Redirect>(&route_path)?;
        if let Some(previous) = &redirect
            && &previous.new == old
        {
            // The checkpoint already adopted the successor; only the cleanup was interrupted.
            if self.log(&previous.old).exists() {
                fs::remove_file(self.log(&previous.old))?;
                sync_dir(&self.dir)?;
            }
            fault("retire-unlink");
            fs::remove_file(&route_path)?;
            return sync_dir(&self.dir);
        }
        let redirect = match redirect {
            Some(redirect) if &redirect.old == old => redirect,
            Some(_) => return Err(invalid()),
            None => {
                let new = self.create_incarnation()?;
                let redirect = Redirect {
                    old: old.clone(),
                    new,
                };
                replace(&route_path, &redirect)?;
                redirect
            }
        };
        let pins = self.pins(old);
        let pins_iter = match fs::read_dir(&pins) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(pins_iter) = pins_iter {
            for entry in pins_iter {
                let path = entry?.path();
                if let Ok(pin) = private_options().read(true).write(true).open(&path)
                    && pin.try_lock().is_ok()
                    && path.exists()
                {
                    fs::remove_file(&path)?;
                }
            }
            fault("retire-before-gate");
            match fs::remove_dir(&pins) {
                Ok(()) => sync_dir(&self.dir)?,
                Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => return Ok(()),
                Err(error) => return Err(error),
            }
            fault("retire-gate");
            super::barrier("retire-gate-pause")?;
        }
        if !self.read_from(checkpoint)?.is_empty() || !checkpoint.pending.is_empty() {
            return Ok(());
        }
        let (_, offset) = Self::header(File::open(self.log(&redirect.new))?, &redirect.new)?;
        checkpoint.incarnation.clone_from(&redirect.new);
        checkpoint.offset = offset;
        self.save(checkpoint)?;
        fault("retire-checkpoint");
        fs::remove_file(self.log(&redirect.old))?;
        sync_dir(&self.dir)?;
        fault("retire-unlink");
        fs::remove_file(route_path)?;
        sync_dir(&self.dir)
    }
}

struct Pin {
    path: PathBuf,
    file: File,
}

impl Drop for Pin {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = self.file.unlock();
    }
}
