//! The shelf follows from the subject, so no agent has to choose a category. And what a general lesson may
//! not hold, because it would tell others about this project.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shelf {
    Language,
    Package,
    Tool,
    Service,
    Platform,
    Practice,
    Project,
    Person,
    Organisation,
    Thing,
}

impl Shelf {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Language => "language",
            Self::Package => "package",
            Self::Tool => "tool",
            Self::Service => "service",
            Self::Platform => "platform",
            Self::Practice => "practice",
            Self::Project => "project",
            Self::Person => "person",
            Self::Organisation => "organisation",
            Self::Thing => "thing",
        }
    }
}

const LANGUAGES: &str = "bash c c# c++ clojure css dart elixir erlang f# go haskell html java javascript julia kotlin \
    lua nix objective-c ocaml perl php powershell python r ruby rust scala shell sql swift typescript zig";
const TOOLS: &str = "ansible babel bazel biome black bundler cargo clippy cmake composer conda docker docker-compose eslint \
    esbuild gcc git gradle helm homebrew just kubectl make maven mypy ninja npm nvm nx pip pnpm podman poetry prettier \
    pulumi pytest rollup ruff rustfmt rustup systemd terraform tmux tsc turbo turborepo uv vim vite vitest webpack yarn";
const SERVICES: &str = "airflow algolia apache auth0 aws azure bitbucket caddy circleci clickhouse cloudflare codeberg \
    cockroachdb datadog digitalocean dynamodb elasticsearch fastly firebase fly gcp github github-actions gitlab grafana \
    haproxy heroku hetzner jenkins jira kafka kubernetes linear mariadb meilisearch memcached minio mongodb mysql nats \
    neon netlify nginx notion opensearch pagerduty planetscale postgres postgresql prometheus rabbitmq railway redis \
    render s3 sendgrid sentry slack sqlite stripe supabase tailscale telegram traefik twilio upstash valkey vault vercel";
const PLATFORMS: &str = "amazon-linux android antigravity arch-linux browser chrome claude-code codex cursor debian edge fedora \
    firefox freebsd gemini-cli grok hermes ios iphone linux macos node nodejs openclaw opencode raspberry-pi safari ubuntu \
    wasm windows wsl";

/// For a subject that nobody named before. Names of packages come from the lock files of a project, so an
/// unknown one here is a practice, or in a chat a person or a thing. Both stay where they are.
pub fn of(subject: &str, in_chat: bool) -> Shelf {
    let is_in = |list: &str| list.split_whitespace().any(|name| name == subject);
    if is_in(LANGUAGES) {
        Shelf::Language
    } else if is_in(TOOLS) {
        Shelf::Tool
    } else if is_in(SERVICES) {
        Shelf::Service
    } else if is_in(PLATFORMS) {
        Shelf::Platform
    } else if in_chat {
        Shelf::Thing
    } else {
        Shelf::Practice
    }
}

/// What in a lesson belongs to one project: a name of `private`, a host, a path, or “we”. None: it may travel.
pub fn private_word(answer: &str, asks: &[String], private: &[String]) -> Option<String> {
    let private: Vec<&str> = private.iter().flat_map(|name| said_as(name)).collect();
    std::iter::once(answer)
        .chain(asks.iter().map(String::as_str))
        .find_map(|text| in_text(text, &private))
}

/// A package of this name says nothing about its project.
const COMMON: &str = "admin api app apps backend base bench bot cli client common config core data database db docs example \
    examples frontend helpers lib libs main mobile model models playground runtime schema scripts sdk server service \
    services shared site store test tests tool tools types ui util utils web website worker workspace";

/// How a text may name it: a private package also by its owner.
fn said_as(name: &str) -> Vec<&str> {
    let Some(package) = name.strip_prefix(super::stack::OWN) else {
        return vec![name];
    };
    let mut parts = package.split('/');
    let owner = match (parts.next(), parts.next()) {
        (Some(scope), Some(_)) if scope.starts_with('@') => Some(&scope[1..]),
        (Some(host), owner) if host.contains('.') => owner,
        _ => None,
    };
    let is_common = |word: &&str| COMMON.split_whitespace().any(|common| common == *word);
    std::iter::once(package)
        .chain(owner)
        .filter(|word| !is_common(word))
        .collect()
}

fn in_text(text: &str, private: &[&str]) -> Option<String> {
    static HOST: OnceLock<Regex> = OnceLock::new();
    static PATH: OnceLock<Regex> = OnceLock::new();
    static ADDRESS: OnceLock<Regex> = OnceLock::new();
    let host = HOST.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b[a-z][a-z0-9+.-]*://[^\s]+|\b\d{1,3}(?:\.\d{1,3}){3}\b|",
            r"\b(?:[a-z0-9-]+\.)+(?:com|net|org|io|dev|app|tech|id|co|ai|cloud|local|internal|lan|corp|me|xyz|page|site)\b",
        ))
        .expect("host pattern")
    });
    let path = PATH.get_or_init(|| {
        Regex::new(concat!(
            r"(?:^|[\s`'(=])(?:~|\.{1,2})?/[\w.-]+/?[\w./-]*|\b[A-Za-z]:\\|",
            r"(?:^|[\s`'(=])[\w.-]+(?:/[\w.-]+)+\.\w+|(?:^|[\s`'(=])[\w.-]+(?:/[\w.-]+){2,}",
        ))
        .expect("path pattern")
    });
    let address =
        ADDRESS.get_or_init(|| Regex::new(r"[\w.+-]+@[\w-]+\.[\w.-]+").expect("address pattern"));
    let lower = text.to_lowercase();
    if let Some(name) = private.iter().find(|name| holds_name(&lower, name)) {
        return Some(format!("it names {name}"));
    }
    if address.is_match(text) {
        return Some("it holds an address".into());
    }
    if let Some(found) = host.find(text) {
        return Some(format!("it names the host {}", found.as_str()));
    }
    if let Some(found) = path.find(text) {
        return Some(format!(
            "it names the path {}",
            found.as_str().trim_matches([' ', '`', '\'', '(', '='])
        ));
    }
    let ours = ["we", "our", "ours", "us", "kami", "kita"];
    let word = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .find(|word| ours.contains(&word.split('\'').next().unwrap_or(word)));
    word.map(|word| format!("it says “{word}”"))
}

/// The name as whole words. Short ones are left out, because they are words of any text.
pub(super) fn holds_name(text: &str, name: &str) -> bool {
    let name = name.trim().to_lowercase();
    if name.chars().count() < 3 {
        return false;
    }
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    text.match_indices(&name).any(|(at, found)| {
        edge(text[..at].chars().next_back()) && edge(text[at + found.len()..].chars().next())
    })
}

#[cfg(test)]
mod tests;
