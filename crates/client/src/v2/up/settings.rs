//! `server/.env`: what `cairn up` was told, and the passwords that it made. Docker Compose reads the same file.

use crate::{Error, create_private_dir, write_private};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The folder `server` beside `config.json`.
#[derive(Clone, Debug)]
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn find() -> Result<Self, Error> {
        let file = crate::selected_config_path()?;
        let folder = file.parent().unwrap_or(Path::new("."));
        // Docker wants a whole path.
        let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_owned());
        Ok(Self(folder.join("server")))
    }

    /// The files of the version that an update makes. They move to `.` when it begins.
    pub fn next(&self) -> Self {
        Self(self.0.join("next"))
    }

    /// The files of the version before, until the new one was tried.
    pub fn before(&self) -> Self {
        Self(self.0.join("before"))
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn write(&self, name: &str, text: &str) -> Result<(), Error> {
        let path = self.file(name);
        create_private_dir(&self.0)
            .and_then(|()| write_private(&path, text.as_bytes()))
            .map_err(|error| Error::Config(format!("cannot write {}: {error}", path.display())))
    }

    /// Takes the files of `from`. What this folder has and `from` hasn't goes.
    pub fn take(&self, from: &Self, names: &[&str]) -> Result<(), Error> {
        for name in names {
            match fs::read_to_string(from.file(name)) {
                Ok(text) => self.write(name, &text)?,
                Err(error) if error.kind() == ErrorKind::NotFound => self.drop(name)?,
                Err(error) => {
                    let path = from.file(name);
                    return Err(Error::Config(format!(
                        "cannot read {}: {error}",
                        path.display()
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn drop(&self, name: &str) -> Result<(), Error> {
        let path = self.file(name);
        match fs::remove_file(&path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(Error::Config(format!(
                "cannot remove {}: {error}",
                path.display()
            ))),
            _ => Ok(()),
        }
    }

    /// The folder itself, when it only held `names`.
    pub fn clear(&self, names: &[&str]) -> Result<(), Error> {
        for name in names {
            self.drop(name)?;
        }
        let _ = fs::remove_dir(&self.0);
        Ok(())
    }
}

pub const FILE: &str = ".env";
const HEAD: &str = "# Written by `cairn up`. Holds passwords: keep it private.\n";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings(pub BTreeMap<String, String>);

impl Settings {
    /// Nothing when `cairn up` never ran here.
    pub fn read(folder: &Folder) -> Result<Option<Self>, Error> {
        let path = folder.file(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Some(Self::parse(&text))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Config(format!(
                "cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    pub fn parse(text: &str) -> Self {
        let value = |text: &str| {
            let text = text.trim();
            match text
                .strip_prefix('\'')
                .and_then(|text| text.strip_suffix('\''))
            {
                Some(quoted) => quoted.replace("\\'", "'"),
                None => text.to_owned(),
            }
        };
        Self(
            text.lines()
                .filter(|line| !line.trim_start().starts_with('#'))
                .filter_map(|line| line.split_once('='))
                .map(|(name, text)| (name.trim().to_owned(), value(text)))
                .collect(),
        )
    }

    /// In single quotes Compose changes nothing, also no `$`.
    pub fn text(&self) -> String {
        self.0.iter().fold(HEAD.to_owned(), |text, (name, value)| {
            text + &format!("{name}='{}'\n", value.replace('\'', "\\'"))
        })
    }

    pub fn write(&self, folder: &Folder) -> Result<(), Error> {
        folder.write(FILE, &self.text())
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .get(name)
            .map(String::as_str)
            .filter(|it| !it.is_empty())
    }

    pub fn set(&mut self, name: &str, value: impl ToString) {
        self.0.insert(name.to_owned(), value.to_string());
    }

    /// Sets it only when nothing is there.
    pub fn first(&mut self, name: &str, value: impl FnOnce() -> String) {
        if self.get(name).is_none() {
            let value = value();
            self.0.insert(name.to_owned(), value);
        }
    }
}
