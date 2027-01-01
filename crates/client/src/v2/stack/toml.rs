//! `Cargo.lock`, `uv.lock` and `poetry.lock`.

use super::{known, order};
use cairn_core::v2::shelf::Shelf;
use cairn_core::v2::stack::Collected;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use toml_edit::{Document, Table};

struct Package {
    name: String,
    version: String,
    public: bool,
    /// It is a part of this project.
    here: bool,
    /// What it needs, with a version where there are several.
    needs: Vec<(String, Option<String>)>,
}

fn packages(text: &str, of: impl Fn(&Table, String, String) -> Package) -> Vec<Package> {
    let Ok(file) = Document::parse(text) else {
        return Vec::new();
    };
    let Some(all) = file.get("package").and_then(|it| it.as_array_of_tables()) else {
        return Vec::new();
    };
    all.iter()
        .filter_map(|table| {
            let name = text_of(table, "name")?;
            let version = text_of(table, "version").unwrap_or_default();
            Some(of(table, name, version))
        })
        .collect()
}

fn text_of(table: &Table, key: &str) -> Option<String> {
    Some(table.get(key)?.as_str()?.to_owned())
}

/// What the project names itself comes before what only its packages need, and of those the newest.
fn add(mut packages: Vec<Package>, all: &mut Collected) {
    let needed: HashSet<(String, Option<String>)> = packages
        .iter()
        .filter(|it| it.here)
        .flat_map(|it| it.needs.clone())
        .collect();
    let mut count: HashMap<String, usize> = HashMap::new();
    for it in &packages {
        *count.entry(it.name.clone()).or_default() += 1;
    }
    let direct = |it: &Package| {
        needed.contains(&(it.name.clone(), Some(it.version.clone())))
            || count[&it.name] == 1 && needed.iter().any(|(name, _)| *name == it.name)
    };
    packages.sort_by_cached_key(|it| std::cmp::Reverse(order(&it.version)));
    for it in &packages {
        let shelf = match it.public {
            true => Shelf::Package,
            false => Shelf::Thing,
        };
        match it.here || direct(it) {
            true => all.named(&it.name, Some(&it.version), shelf),
            false => all.add(&it.name, Some(&it.version), shelf),
        }
    }
}

pub(super) fn cargo(text: &str, all: &mut Collected) {
    known(all, "rust", None);
    known(all, "cargo", None);
    let packages = packages(text, |table, name, version| {
        let source = text_of(table, "source");
        let needs = table.get("dependencies").and_then(|it| it.as_array());
        Package {
            public: source.as_deref().is_some_and(|source| {
                source == "registry+https://github.com/rust-lang/crates.io-index"
                    || source.starts_with("sparse+https://index.crates.io")
            }),
            here: source.is_none(),
            needs: needs
                .into_iter()
                .flatten()
                .filter_map(|it| {
                    let mut words = it.as_str()?.split(' ');
                    Some((words.next()?.to_owned(), words.next().map(str::to_owned)))
                })
                .collect(),
            name,
            version,
        }
    });
    add(packages, all);
}

/// PyPI has no private packages.
fn is_pypi(url: &str) -> bool {
    ["https://pypi.org/", "https://files.pythonhosted.org/"]
        .iter()
        .any(|host| url.starts_with(host))
}

/// `Foo_Bar.baz` and `foo-bar-baz` are one package.
fn python_name(name: &str) -> String {
    name.to_lowercase().replace(['_', '.'], "-")
}

pub(super) fn uv(text: &str, all: &mut Collected) {
    known(all, "python", None);
    known(all, "uv", None);
    let packages = packages(text, |table, name, version| {
        let source = table.get("source").and_then(|it| it.as_table_like());
        let from = |key: &str| source.and_then(|it| it.get(key)?.as_str());
        let here = ["virtual", "editable", "directory"]
            .iter()
            .any(|key| from(key).is_some());
        let needs = ["dependencies"]
            .iter()
            .filter_map(|key| table.get(key)?.as_array());
        let mut needs: Vec<_> = needs.flatten().filter_map(need).collect();
        for groups in ["dev-dependencies", "optional-dependencies"] {
            let groups = table.get(groups).and_then(|it| it.as_table_like());
            for (_, list) in groups.into_iter().flat_map(|it| it.iter()) {
                needs.extend(list.as_array().into_iter().flatten().filter_map(need));
            }
        }
        Package {
            public: from("registry").is_some_and(is_pypi),
            here,
            needs,
            name: python_name(&name),
            version,
        }
    });
    add(packages, all);
}

fn need(value: &toml_edit::Value) -> Option<(String, Option<String>)> {
    let table = value.as_inline_table()?;
    let text = |key: &str| table.get(key)?.as_str().map(str::to_owned);
    Some((python_name(&text("name")?), text("version")))
}

pub(super) fn poetry(text: &str, folder: &Path, all: &mut Collected) {
    known(all, "python", None);
    known(all, "poetry", None);
    let own = std::fs::read_to_string(folder.join("pyproject.toml")).unwrap_or_default();
    if let Ok(own) = Document::parse(own.as_str()) {
        let name = |path: &[&str]| {
            path.iter()
                .try_fold(own.as_item(), |it, key| it.get(key))?
                .as_str()
                .map(str::to_owned)
        };
        let named = name(&["project", "name"]).or_else(|| name(&["tool", "poetry", "name"]));
        if let Some(name) = named {
            all.named(&python_name(&name), None, Shelf::Thing);
        }
    }
    let packages = packages(text, |table, name, version| {
        let source = table.get("source").and_then(|it| it.as_table_like());
        let url = source.and_then(|it| it.get("url")?.as_str());
        Package {
            public: source.is_none() || url.is_some_and(is_pypi),
            here: false,
            needs: Vec::new(),
            name: python_name(&name),
            version,
        }
    });
    add(packages, all);
}
