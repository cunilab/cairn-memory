//! A device token replaced by another one on this computer. The evidence is the config file that
//! held the old token: no recorded config file may still hold it, and the server must have accepted
//! this computer's installation proof for the old device.

use super::journal::Owner;
use super::sender::{DISCOVER, directories};
use super::{Route, Spool, create_tree, fingerprint, optional, read, replace};
use crate::{Client, Config, Error};
use cairn_core::id::sha256_hex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const TAKE_OVER: &str = "/cairn-memory/hook-writer/take-over";
/// The one reason that only says to wait: a later pass tries again.
pub(super) const NOT_YET: &str = "the replaced token's work could not be handed over yet";

#[derive(Default)]
pub(super) struct Handover {
    /// Devices whose work and conversations move to the current one.
    pub replaced: Vec<String>,
    /// Why another device's work stays, by device.
    pub unmoved: BTreeMap<String, String>,
    /// Devices whose check may pass on a later try.
    pub pending: BTreeSet<String>,
}

impl Spool {
    fn config_record(&self, path: &Path) -> io::Result<PathBuf> {
        let path = std::path::absolute(path)?;
        Ok(self
            .dir
            .join("configs")
            .join(sha256_hex(&[&path.to_string_lossy()])))
    }

    /// Records that this config file holds this token: one entry for each token it ever held.
    pub(super) fn note_config(&self) -> io::Result<()> {
        let Some(path) = self.config.path() else {
            return Ok(());
        };
        let record = self.config_record(path)?;
        let entry = record.join(&self.fingerprint);
        if !entry.exists() {
            create_tree(&record)?;
            replace(&entry, &std::path::absolute(path)?)?;
        }
        Ok(())
    }

    /// Tokens, other than this one, that a recorded config file holds: each sends its own work.
    pub(super) fn other_tokens(&self) -> BTreeSet<String> {
        self.recorded_configs()
            .unwrap_or_default()
            .iter()
            .filter_map(|path| held(path, self.config.url()).ok().flatten())
            .map(|config| fingerprint(&config.token))
            .filter(|token| *token != self.fingerprint)
            .collect()
    }

    /// Every config file recorded for this server, in this state folder and the other ones.
    fn recorded_configs(&self) -> io::Result<BTreeSet<PathBuf>> {
        let mut paths = BTreeSet::new();
        let others = self.other_folders();
        let others = others.iter().map(|folder| self.at(folder).dir);
        for spool in std::iter::once(self.dir.clone()).chain(others) {
            for record in directories(&spool.join("configs"))? {
                // A name with an extension is an entry still being written.
                if let Some(entry) = directories(&record)?
                    .into_iter()
                    .find(|entry| entry.extension().is_none())
                {
                    paths.insert(read(&entry)?);
                }
            }
        }
        Ok(paths)
    }
}

/// Whose token `config` holds, as the server says it.
fn ask(config: Config) -> Result<Value, Error> {
    let timeout = super::super::deadline(Duration::from_secs(2));
    Client::with_timeout(config, timeout).post(DISCOVER, &json!({}))
}

/// The token the config file at `path` holds for the server at `url`.
fn held(path: &Path, url: &str) -> io::Result<Option<Config>> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let stored: Value = serde_json::from_str(&raw).map_err(io::Error::other)?;
    Ok(stored["url"]
        .as_str()
        .zip(stored["token"].as_str())
        .and_then(|(url, token)| Config::new(url, token).ok())
        .filter(|config| config.url() == url))
}

/// Which devices of `owner`'s account the current one replaced. A check that cannot be made moves
/// nothing.
pub(super) fn check(spool: &Spool, client: &Client, owner: &Owner) -> io::Result<Handover> {
    let mut found = Handover::default();
    let (Some(current), Some(config)) = (owner.device.as_deref(), spool.config.path()) else {
        return Ok(found);
    };
    let route = |token: &str| {
        optional::<Route>(&spool.dir.join("owners").join(token))
            .ok()
            .flatten()
    };
    let mut candidates: BTreeSet<String> = directories(&spool.config_record(config)?)?
        .iter()
        .filter_map(|entry| route(entry.file_name()?.to_str()?))
        .filter(|route| route.owner.person == owner.person)
        .filter_map(|route| route.owner.device)
        .filter(|device| device != current)
        .collect();
    if candidates.is_empty() {
        return Ok(found);
    }
    // A device whose token a config file still holds was not replaced.
    for path in spool.recorded_configs()? {
        let device = held(&path, spool.config.url())
            .map_err(|_| ())
            .and_then(|other| {
                let Some(other) = other else { return Ok(None) };
                match route(&fingerprint(&other.token)) {
                    Some(route) => Ok(route.owner.device),
                    // A token that has sent nothing yet: only the server knows whose it is.
                    None => match ask(other) {
                        Ok(reply) => Ok(reply["device_id"].as_str().map(str::to_owned)),
                        Err(Error::Status {
                            status: 401 | 403, ..
                        }) => Ok(None),
                        Err(_) => Err(()),
                    },
                }
            });
        match device {
            Ok(Some(device)) if candidates.remove(&device) => {
                let reason = "another config file still uses a token of the replaced device";
                found.unmoved.insert(device, reason.to_owned());
            }
            Ok(_) => {}
            Err(()) => {
                for device in std::mem::take(&mut candidates) {
                    let reason = format!(
                        "it cannot be checked whether config file {} still uses the replaced token",
                        path.display()
                    );
                    found.pending.insert(device.clone());
                    found.unmoved.insert(device, reason);
                }
            }
        }
    }
    let proof = spool.proof()?;
    for device in candidates {
        let confirmed = spool.dir.join("replaced");
        let record = confirmed.join(sha256_hex(&[&device]));
        if optional::<String>(&record)?.as_deref() != Some(current) {
            let request = json!({"installation_proof": proof, "source_device_id": device});
            if let Err(error) = client.post(TAKE_OVER, &request) {
                let reason = match error {
                    Error::Status {
                        status: 404 | 405, ..
                    } => {
                        "the server cannot hand work over from a replaced device token; update the \
                         server"
                    }
                    Error::Status {
                        status: 401 | 403, ..
                    } => "the server cannot verify that this computer held the replaced token",
                    _ => {
                        found.pending.insert(device.clone());
                        NOT_YET
                    }
                };
                found.unmoved.insert(device, reason.to_owned());
                continue;
            }
            create_tree(&confirmed)?;
            replace(&record, &current)?;
        }
        found.replaced.push(device);
    }
    Ok(found)
}
