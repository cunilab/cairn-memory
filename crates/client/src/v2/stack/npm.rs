//! `package-lock.json` and `pnpm-lock.yaml`.

use super::{known, order};
use cairn_core::v2::shelf::{self, Shelf};
use cairn_core::v2::stack::{Collected, one_name};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;
use yaml_serde::Value as Yaml;

/// Where the packages come from, as the settings of npm say. A lock file often leaves it out.
#[derive(Debug, Default)]
pub(super) struct Registries {
    usual: Option<String>,
    of_scope: HashMap<String, String>,
}

fn is_public_host(url: &str) -> bool {
    [
        "https://registry.npmjs.org",
        "http://registry.npmjs.org",
        "https://registry.yarnpkg.com",
    ]
    .iter()
    .any(|host| url.trim_end_matches('/') == *host || url.starts_with(&format!("{host}/")))
}

fn scope(name: &str) -> Option<&str> {
    Some(name.split_once('/')?.0).filter(|scope| scope.starts_with('@'))
}

impl Registries {
    pub fn of(top: &Path, folder: &Path) -> Self {
        let home = std::env::home_dir().unwrap_or_default();
        let mut all = Self::default();
        // The nearest one wins.
        for place in [home.as_path(), top, folder] {
            all.add(&std::fs::read_to_string(place.join(".npmrc")).unwrap_or_default());
        }
        all
    }

    pub fn add(&mut self, npmrc: &str) {
        for line in npmrc.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim().trim_matches('"').to_owned());
            match key.strip_suffix(":registry") {
                Some(scope) => drop(self.of_scope.insert(scope.to_lowercase(), value)),
                None if key == "registry" => self.usual = Some(value),
                None => {}
            }
        }
    }

    /// `from`: the address in the lock file.
    fn is_public(&self, name: &str, from: Option<&str>) -> bool {
        let of_scope = scope(name).and_then(|scope| self.of_scope.get(scope));
        match (from, of_scope.or(self.usual.as_ref())) {
            (Some(from), _) => is_public_host(from),
            (None, Some(registry)) => is_public_host(registry),
            (None, None) => true,
        }
    }
}

struct Package {
    name: String,
    version: Option<String>,
    public: bool,
    /// What the project names itself is 0 and what a part of it names is 1.
    far: usize,
}

/// What the parts of a project for tests and examples name doesn't say what the project uses.
fn far(part: &str) -> usize {
    match part {
        "" | "." => 0,
        _ if super::is_aside(Path::new(part)) => 2,
        _ => 1,
    }
}

const NEEDS: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];

/// npm has private packages too, and a lock file doesn't say which. So everything in the scope of one of the
/// project's own packages counts as its own.
fn add(mut packages: Vec<Package>, own: &[String], all: &mut Collected) {
    known(all, "javascript", None);
    known(all, "node", None);
    let scopes: Vec<&str> = own.iter().filter_map(|name| scope(name)).collect();
    for it in &mut packages {
        it.public &=
            !own.contains(&it.name) && !scope(&it.name).is_some_and(|it| scopes.contains(&it));
    }
    packages.sort_by_cached_key(|it| {
        let version = it.version.as_deref().map(order).unwrap_or_default();
        (it.far, std::cmp::Reverse(version))
    });
    for name in own {
        all.named(name, None, Shelf::Thing);
    }
    for it in packages {
        let version = it.version.as_deref();
        let shelf = match it.public {
            // A few programs and languages come as a package.
            true => match shelf::of(one_name(&it.name), false) {
                shelf @ (Shelf::Language | Shelf::Tool) => shelf,
                _ => Shelf::Package,
            },
            false => Shelf::Thing,
        };
        match it.far < 2 {
            true => all.named(&it.name, version, shelf),
            false => all.add(&it.name, version, shelf),
        }
    }
}

pub(super) fn package_lock(text: &str, registries: &Registries, all: &mut Collected) {
    let Ok(lock) = serde_json::from_str::<Value>(text) else {
        return;
    };
    known(all, "npm", None);
    let (mut packages, mut own) = (Vec::new(), Vec::new());
    match lock["packages"].as_object() {
        Some(entries) => {
            let named = named(entries);
            for (path, entry) in entries {
                let name = entry["name"].as_str();
                let Some((_, folder)) = path.rsplit_once("node_modules/") else {
                    // The project itself, or one of its workspaces.
                    own.extend(name.or(lock["name"].as_str()).map(str::to_lowercase));
                    continue;
                };
                // Under another name when somebody gave it one.
                let name = name.unwrap_or(folder).to_lowercase();
                if entry["link"] == true {
                    own.push(name);
                    continue;
                }
                packages.push(Package {
                    version: entry["version"].as_str().map(str::to_owned),
                    public: registries.is_public(&name, entry["resolved"].as_str()),
                    far: named.get(path).copied().unwrap_or(2),
                    name,
                });
            }
        }
        // Before npm 7.
        None => {
            own.extend(lock["name"].as_str().map(str::to_lowercase));
            older(&lock["dependencies"], registries, &mut packages);
        }
    }
    add(packages, &own, all);
}

/// The entries that the project and its workspaces name, and how far each is.
fn named(entries: &Map<String, Value>) -> HashMap<String, usize> {
    let mut all = HashMap::new();
    let parts = entries
        .iter()
        .filter(|(path, _)| !path.contains("node_modules/"));
    for (part, entry) in parts {
        let names = NEEDS.iter().filter_map(|kind| entry[*kind].as_object());
        for name in names.flat_map(Map::keys) {
            // npm looks in the folder itself, and then in the ones above it.
            let mut places = Path::new(part).ancestors().map(|folder| {
                let folder = folder.to_string_lossy();
                let edge = if folder.is_empty() { "" } else { "/" };
                format!("{folder}{edge}node_modules/{name}")
            });
            if let Some(path) = places.find(|path| entries.contains_key(path)) {
                let nearest = all.entry(path).or_insert(2);
                *nearest = far(part).min(*nearest);
            }
        }
    }
    all
}

fn older(entries: &Value, registries: &Registries, packages: &mut Vec<Package>) {
    for (name, entry) in entries.as_object().into_iter().flatten() {
        // `file:`, `git+ssh:` and the like stand in place of the version.
        let version = entry["version"].as_str().unwrap_or_default();
        let from = entry["resolved"]
            .as_str()
            .or(version.contains(':').then_some(version));
        packages.push(Package {
            name: name.to_lowercase(),
            version: Some(version.to_owned()),
            public: registries.is_public(name, from),
            far: 2,
        });
        older(&entry["dependencies"], registries, packages);
    }
}

/// `react@19.0.0(x@1)`, `/react@19.0.0` and `/react/19.0.0_x@1` of older ones.
fn pnpm_name(key: &str) -> Option<(String, String)> {
    let key = key.trim_start_matches('/').split('(').next()?;
    let at = match key.char_indices().skip(1).find(|(_, c)| *c == '@') {
        Some((at, _)) => at,
        None => key.rfind('/')?,
    };
    let version = key[at + 1..].split('_').next()?;
    Some((key[..at].to_lowercase(), version.to_owned()))
}

/// Since pnpm 11 the file can hold two documents, and the first one is about pnpm itself. Since pnpm 12 the
/// second one is JSON with a comma after the last entry, which is YAML too.
pub(super) fn pnpm(text: &str, folder: &Path, registries: &Registries, all: &mut Collected) {
    let documents = yaml_serde::Deserializer::from_str(text).map(Yaml::deserialize);
    let documents: Vec<Yaml> = documents.map_while(Result::ok).collect();
    let (itself, locks): (Vec<&Yaml>, Vec<&Yaml>) = documents
        .iter()
        .filter(|it| it.is_mapping())
        .partition(|it| manager(it).is_some());
    let version = itself
        .iter()
        .find_map(|it| manager(it)?.get("pnpm")?.get("version")?.as_str());
    if !documents.is_empty() {
        known(all, "pnpm", version);
    }
    for lock in locks {
        pnpm_lock(lock, folder, registries, all);
    }
}

fn manager(lock: &Yaml) -> Option<&Yaml> {
    lock.get("importers")?
        .get(".")?
        .get("packageManagerDependencies")
}

fn pnpm_lock(lock: &Yaml, folder: &Path, registries: &Registries, all: &mut Collected) {
    let (mut packages, mut own) = (Vec::new(), Vec::new());
    let parts = lock.get("importers").or(lock.get("projects"));
    let parts: Vec<(&str, &Yaml)> = match parts.and_then(Yaml::as_mapping) {
        Some(all) => all
            .iter()
            .filter_map(|(path, it)| Some((path.as_str()?, it)))
            .collect(),
        None => vec![(".", lock)],
    };
    let mut named = HashMap::new();
    for (path, part) in parts {
        let manifest = std::fs::read_to_string(folder.join(path).join("package.json")).ok();
        let manifest: Option<Map<String, Value>> = manifest
            .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok());
        own.extend(manifest.and_then(|it| Some(it.get("name")?.as_str()?.to_lowercase())));
        let needs = NEEDS
            .iter()
            .filter_map(|kind| part.get(*kind)?.as_mapping());
        for (name, entry) in needs.flatten() {
            let version = entry.get("version").unwrap_or(entry).as_str();
            let (Some(name), Some(version)) = (name.as_str(), version) else {
                continue;
            };
            let version = version.trim_start_matches('/');
            let found = match version.starts_with(|c: char| c.is_ascii_digit()) {
                true => {
                    let version = version.split(['(', '_']).next().unwrap_or_default();
                    (name.to_lowercase(), version.to_owned())
                }
                false if version.starts_with("link:") || version.starts_with("file:") => {
                    own.push(name.to_lowercase());
                    continue;
                }
                // Under another name: `string-width@4.2.3`.
                false => match pnpm_name(version) {
                    Some(found) => found,
                    None => continue,
                },
            };
            let nearest = named.entry(found).or_insert(2);
            *nearest = far(path).min(*nearest);
        }
    }
    let listed = lock.get("packages").and_then(Yaml::as_mapping);
    for (key, entry) in listed.into_iter().flatten() {
        let Some((name, version)) = key.as_str().and_then(pnpm_name) else {
            continue;
        };
        if version.starts_with("file:") || version.starts_with("link:") {
            own.push(name);
            continue;
        }
        let from = |key: &str| {
            let place = entry.get("resolution").unwrap_or(entry);
            place.get(key)?.as_str()
        };
        // One from git or from a folder has no hash of its content.
        let public = from("integrity").is_some() && registries.is_public(&name, from("tarball"));
        let found = (name, version);
        packages.push(Package {
            public,
            far: named.get(&found).copied().unwrap_or(2),
            name: found.0,
            version: Some(found.1),
        });
    }
    add(packages, &own, all);
}
