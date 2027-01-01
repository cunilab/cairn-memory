//! The files for CI and for containers: which programs and services a project works with.

use super::known;
use cairn_core::v2::stack::Collected;
use yaml_serde::Value;

/// At the top of the project, besides the workflows of GitHub.
pub(super) const OTHERS: [&str; 5] = [
    ".gitlab-ci.yml",
    "compose.yaml",
    "compose.yml",
    "docker-compose.yml",
    "docker-compose.yaml",
];

/// An action that brings a program, and the field that names its version.
const ACTIONS: [(&str, &str, &str); 14] = [
    ("actions/setup-node", "node", "node-version"),
    ("actions/setup-python", "python", "python-version"),
    ("actions/setup-go", "go", "go-version"),
    ("actions/setup-java", "java", "java-version"),
    ("pnpm/action-setup", "pnpm", "version"),
    ("astral-sh/setup-uv", "uv", "version"),
    ("docker/", "docker", ""),
    (
        "hashicorp/setup-terraform",
        "terraform",
        "terraform_version",
    ),
    ("azure/setup-helm", "helm", "version"),
    ("azure/", "azure", ""),
    ("aws-actions/", "aws", ""),
    ("google-github-actions/", "gcp", ""),
    ("cloudflare/", "cloudflare", ""),
    ("supabase/setup-cli", "supabase", ""),
];

pub(super) fn of_ci(text: &str, all: &mut Collected) {
    let Ok(file) = yaml_serde::from_str::<Value>(text) else {
        return;
    };
    let is_workflow = file.get("jobs").is_some();
    if is_workflow {
        known(all, "github-actions", None);
    } else if file.get("services").is_none_or(|it| !it.is_mapping()) {
        known(all, "gitlab", None);
    } else {
        known(all, "docker", None);
    }
    look(&file, all);
}

fn look(value: &Value, all: &mut Collected) {
    match value {
        Value::Mapping(entries) => {
            for (key, inner) in entries {
                match (key.as_str().unwrap_or_default(), inner) {
                    ("uses", Value::String(action)) => uses(action, value.get("with"), all),
                    ("run" | "command", Value::String(script)) => runs(script, all),
                    ("image" | "container", Value::String(name)) => image(name, all),
                    ("script" | "before_script" | "after_script", Value::Sequence(lines)) => {
                        lines
                            .iter()
                            .filter_map(Value::as_str)
                            .for_each(|line| runs(line, all));
                    }
                    // In a list of services of GitLab an image stands alone.
                    ("services", Value::Sequence(names)) => {
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .for_each(|name| image(name, all));
                        look(inner, all);
                    }
                    _ => look(inner, all),
                }
            }
        }
        Value::Sequence(values) => values.iter().for_each(|value| look(value, all)),
        _ => {}
    }
}

fn uses(action: &str, with: Option<&Value>, all: &mut Collected) {
    let Some((_, name, field)) = ACTIONS.iter().find(|(start, ..)| action.starts_with(start))
    else {
        return;
    };
    let version = with
        .and_then(|with| with.get(*field))
        .and_then(|it| match it {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
    known(all, name, version.as_deref());
}

/// The program at the start of each command.
fn runs(script: &str, all: &mut Collected) {
    for command in script.split(['\n', ';', '|', '&', '(']) {
        let mut words = command.split_whitespace();
        let first = words.find(|word| {
            // `sudo`, `env` and `NAME=value` stand before it.
            !matches!(
                *word,
                "sudo" | "env" | "exec" | "time" | "then" | "do" | "if" | "!"
            ) && !word.contains('=')
        });
        if let Some(name) = first {
            known(all, name, None);
        }
    }
}

/// `ghcr.io/acme/postgres:17.2-alpine@sha256:…` is PostgreSQL 17.2.
fn image(name: &str, all: &mut Collected) {
    let name = name.split('@').next().unwrap_or_default();
    let last = name.rsplit('/').next().unwrap_or_default();
    let (name, tag) = last.split_once(':').unwrap_or((last, ""));
    let version = tag.split('-').next().filter(|it| !it.is_empty());
    known(all, name, version);
}
