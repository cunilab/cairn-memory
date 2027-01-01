//! `go.mod` names every module of a build with its version, and `go.sum` also the ones that lost. So the
//! versions come from `go.mod`, and `go.sum` only says that somebody loaded them.

use super::known;
use cairn_core::v2::shelf::Shelf;
use cairn_core::v2::stack::Collected;
use std::path::Path;

/// `github.com/acme` of `github.com/acme/shop/v2`, and the host alone where no owner follows it.
fn owner(module: &str) -> Option<String> {
    let mut parts = module.split('/');
    let (host, owner) = (parts.next()?, parts.next()?);
    host.contains('.').then(|| format!("{host}/{owner}"))
}

/// `GOPRIVATE` holds patterns of the start of a path, with `*` inside a part.
fn is_named(patterns: &str, module: &str) -> bool {
    let fits = |pattern: &str, part: &str| match pattern.split_once('*') {
        None => pattern == part,
        Some((start, end)) => {
            part.len() >= start.len() + end.len() && part.starts_with(start) && part.ends_with(end)
        }
    };
    patterns
        .split(',')
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .any(|pattern| {
            let mut parts = module.split('/');
            pattern
                .trim_end_matches('/')
                .split('/')
                .all(|pattern| parts.next().is_some_and(|part| fits(pattern, part)))
        })
}

/// What this computer says about private modules: without it, Go itself couldn't load one.
fn private_modules() -> String {
    let names = ["GOPRIVATE", "GONOSUMDB", "GONOPROXY"];
    let mut all: Vec<String> = names
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .collect();
    let settings = std::env::var_os("GOENV").map(Into::into).or_else(|| {
        let home = std::env::home_dir()?;
        Some(match std::env::consts::OS {
            "windows" => home.join("AppData/Roaming/go/env"),
            "macos" => home.join("Library/Application Support/go/env"),
            _ => home.join(".config/go/env"),
        })
    });
    let text = settings.and_then(|file| std::fs::read_to_string(file).ok());
    for line in text.iter().flat_map(|text| text.lines()) {
        if let Some((name, value)) = line.split_once('=')
            && names.contains(&name)
        {
            all.push(value.to_owned());
        }
    }
    all.join(",")
}

pub(super) fn module(text: &str, folder: &Path, all: &mut Collected) {
    let loaded = std::fs::read_to_string(folder.join("go.sum")).unwrap_or_default();
    read(text, &loaded, &private_modules(), all);
}

pub(super) fn read(text: &str, loaded: &str, private: &str, all: &mut Collected) {
    let (mut block, mut mine, mut language) = ("", None, None);
    let (mut needed, mut replaced) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let (line, note) = line.split_once("//").unwrap_or((line, ""));
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { continue };
        let words: Vec<&str> = match (block, first) {
            (_, ")") => {
                block = "";
                continue;
            }
            ("", _) if line.trim_end().ends_with('(') => {
                block = first;
                continue;
            }
            ("", _) => words.collect(),
            (..) => std::iter::once(first).chain(words).collect(),
        };
        match (if block.is_empty() { first } else { block }, &words[..]) {
            ("module", [name, ..]) => mine = Some(name.trim_matches('"').to_owned()),
            ("go", [version, ..]) => language = Some((*version).to_owned()),
            ("require", [name, version, ..]) => {
                needed.push((
                    name.trim_matches('"').to_owned(),
                    (*version).to_owned(),
                    note.contains("indirect"),
                ));
            }
            // `a => ../b` and `a => example.com/fork v1.0.0`
            ("replace", [name, .., "=>", to]) if to.starts_with(['.', '/']) => {
                replaced.push((*name).to_owned())
            }
            _ => {}
        }
    }
    known(all, "go", language.as_deref());
    let owner_here = mine.as_deref().and_then(owner);
    if let Some(mine) = &mine {
        all.named(mine, None, Shelf::Thing);
    }
    for (name, version, indirect) in &needed {
        let own = replaced.contains(name)
            || owner_here.is_some() && owner(name) == owner_here
            || is_named(private, name);
        if !own && !loaded.is_empty() && !loaded.contains(&format!("{name} {version}")) {
            continue;
        }
        let shelf = if own { Shelf::Thing } else { Shelf::Package };
        match indirect {
            true => all.add(name, Some(version), shelf),
            false => all.named(name, Some(version), shelf),
        }
    }
}
