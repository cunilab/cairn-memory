//! When a memory applies: repo-relative paths, command prefixes, and agent ids.
//! A missing field and JSON null both mean unrestricted. They stay distinct until save.

use crate::capture::redact_sensitive_content;
use crate::memory::{Entity, EntityKind};
use crate::process::entities::{command_prefixes, command_signature};
use serde::Deserialize;
use serde::de::Error as _;
use serde_json::{Map, Value};

const AGENTS: [&str; 6] = [
    "claude",
    "codex",
    "grok",
    "antigravity",
    "hermes",
    "opencode",
];
const MAX_ITEMS: usize = 8;
const MAX_VALUE_BYTES: usize = 128;
const MAX_OBJECT_BYTES: usize = 2048;

/// One validated selector. Absent dimensions are empty and are omitted from JSON.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct AppliesWhen {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

impl AppliesWhen {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("applies_when")
    }

    /// `applies_when` only narrows a push; it adds no entity. A `paths` or `commands` selector that
    /// no entity of the note answers can never match, so the note is never pushed there. A symbol
    /// entity pushes the note on any file that reads the symbol, so it keeps `paths` possible.
    pub fn matches_no_entity(&self, entities: &[Entity]) -> bool {
        let any = |kind: EntityKind, test: &dyn Fn(&str) -> bool| {
            entities.iter().any(|e| e.kind == kind && test(&e.name))
        };
        let path_missed = !self.paths.is_empty()
            && !entities.iter().any(|e| e.kind == EntityKind::Symbol)
            && !self.paths.iter().any(|path| {
                let dir = path.trim_end_matches('/');
                any(EntityKind::File, &|name| {
                    name == path || (path.ends_with('/') && name.starts_with(path.as_str()))
                }) || any(EntityKind::Module, &|name| {
                    path.starts_with(&format!("{name}/")) || name.starts_with(dir)
                })
            });
        let command_missed = !self.commands.is_empty()
            && !self.commands.iter().any(|command| {
                let signature = command_signature(command);
                let prefixes = command_prefixes(command);
                any(EntityKind::Command, &|name| {
                    name == command
                        || name.starts_with(&format!("{command} "))
                        || command.starts_with(&format!("{name} "))
                        || prefixes.iter().any(|prefix| prefix == name)
                        || signature
                            .as_ref()
                            .is_some_and(|signature| command_prefixes(name).contains(signature))
                })
            });
        path_missed || command_missed
    }
}

/// Presence of `applies_when` on a save. `Option<Option<_>>` cannot tell null from missing.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum AppliesWhenField {
    #[default]
    Missing,
    Null,
    Value(AppliesWhen),
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppliesWhenError {
    /// A JSON type. The HTTP layer keeps serde's own type error.
    Type,
    Invalid(&'static str),
}

impl AppliesWhenError {
    fn message(&self) -> String {
        match self {
            Self::Type => "invalid type".to_owned(),
            Self::Invalid(reason) => format!("Invalid applies_when: {reason}."),
        }
    }
}

impl AppliesWhenField {
    pub fn parse(value: &Value) -> Result<Self, AppliesWhenError> {
        let Value::Object(map) = value else {
            return Err(AppliesWhenError::Type);
        };
        let compact = serde_json::to_vec(value).map_err(|_| AppliesWhenError::Type)?;
        if compact.len() > MAX_OBJECT_BYTES {
            return Err(AppliesWhenError::Invalid("object exceeds 2048 bytes"));
        }
        for key in map.keys() {
            if !matches!(key.as_str(), "paths" | "commands" | "agents") {
                return Err(AppliesWhenError::Invalid("unknown selector"));
            }
        }
        if map.is_empty() {
            return Err(AppliesWhenError::Invalid(
                "expected a nonempty selector object",
            ));
        }
        let mut paths = take_list(map, "paths")?;
        let mut commands = take_list(map, "commands")?;
        let mut agents = take_list(map, "agents")?;
        if let Some(items) = paths.as_deref_mut() {
            validate_texts(items, Dimension::Path)?;
        }
        if let Some(items) = commands.as_deref_mut() {
            validate_texts(items, Dimension::Command)?;
        }
        if let Some(items) = agents.as_deref_mut() {
            validate_texts(items, Dimension::Agent)?;
        }
        Ok(Self::Value(AppliesWhen {
            paths: paths.unwrap_or_default(),
            commands: commands.unwrap_or_default(),
            agents: agents.unwrap_or_default(),
        }))
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    pub fn is_explicit(&self) -> bool {
        !self.is_missing()
    }

    /// The canonical JSON stored for a new row. Missing and null both store SQL NULL.
    pub fn stored_value(&self) -> Option<Value> {
        match self {
            Self::Missing | Self::Null => None,
            Self::Value(value) => Some(value.to_value()),
        }
    }

    pub fn stored(&self) -> Option<AppliesWhen> {
        match self {
            Self::Missing | Self::Null => None,
            Self::Value(value) => Some(value.clone()),
        }
    }

    /// A correction that omitted the field takes the locked row's selectors.
    pub fn inherited(stored: Option<AppliesWhen>) -> Self {
        match stored {
            Some(value) => Self::Value(value),
            None => Self::Null,
        }
    }
}

enum Dimension {
    Path,
    Command,
    Agent,
}

fn take_list(map: &Map<String, Value>, key: &str) -> Result<Option<Vec<String>>, AppliesWhenError> {
    let Some(value) = map.get(key) else {
        return Ok(None);
    };
    let Value::Array(items) = value else {
        return Err(AppliesWhenError::Type);
    };
    if items.is_empty() || items.len() > MAX_ITEMS {
        return Err(AppliesWhenError::Invalid("expected 1 to 8 strings"));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(text) = item else {
            return Err(AppliesWhenError::Type);
        };
        out.push(text.clone());
    }
    Ok(Some(out))
}

fn validate_texts(items: &mut [String], dimension: Dimension) -> Result<(), AppliesWhenError> {
    for item in items.iter_mut() {
        if item.chars().any(char::is_control) || item.len() > MAX_VALUE_BYTES {
            return Err(AppliesWhenError::Invalid("invalid selector text"));
        }
        match dimension {
            Dimension::Command => {
                if redact_sensitive_content(item) != *item {
                    return Err(AppliesWhenError::Invalid(
                        "selector contains sensitive text",
                    ));
                }
                let normalized = item.split_whitespace().collect::<Vec<_>>().join(" ");
                if normalized.is_empty() {
                    return Err(AppliesWhenError::Invalid("invalid selector text"));
                }
                *item = normalized;
            }
            Dimension::Path | Dimension::Agent => {
                if item.is_empty() || item.len() != item.trim().len() {
                    return Err(AppliesWhenError::Invalid("invalid selector text"));
                }
                if redact_sensitive_content(item) != *item {
                    return Err(AppliesWhenError::Invalid(
                        "selector contains sensitive text",
                    ));
                }
                if matches!(dimension, Dimension::Path) && !valid_relative_path(item) {
                    return Err(AppliesWhenError::Invalid("invalid relative path"));
                }
                if matches!(dimension, Dimension::Agent) && !AGENTS.contains(&item.as_str()) {
                    return Err(AppliesWhenError::Invalid("unknown agent"));
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    for item in items.iter() {
        if !seen.insert(item.clone()) {
            return Err(AppliesWhenError::Invalid("duplicate selector"));
        }
    }
    items.sort();
    Ok(())
}

fn valid_relative_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return false;
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    let body = match path.strip_suffix('/') {
        Some(stripped) if stripped.is_empty() || stripped.ends_with('/') => return false,
        Some(stripped) => stripped,
        None => path,
    };
    body.split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

pub fn deserialize_field<'de, D>(deserializer: D) -> Result<AppliesWhenField, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(AppliesWhenField::Null);
    }
    match AppliesWhenField::parse(&value) {
        Ok(field) => Ok(field),
        Err(AppliesWhenError::Type) => Err(D::Error::invalid_type(
            serde::de::Unexpected::Other("applies_when"),
            &"object or null",
        )),
        Err(error) => Err(D::Error::custom(error.message())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::SaveInput;
    use serde_json::json;

    fn parsed(value: Value) -> AppliesWhen {
        match AppliesWhenField::parse(&value).expect("valid") {
            AppliesWhenField::Value(value) => value,
            other => panic!("expected a value, got {other:?}"),
        }
    }

    fn invalid(value: Value) -> String {
        AppliesWhenField::parse(&value)
            .expect_err("invalid")
            .message()
    }

    fn save(value: Value) -> Result<SaveInput, String> {
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    #[test]
    fn missing_and_null_stay_distinct() {
        let missing = save(json!({"kind":"note","title":"t","summary":"s"})).unwrap();
        assert!(missing.applies_when.is_missing());
        let null =
            save(json!({"kind":"note","title":"t","summary":"s","applies_when":null})).unwrap();
        assert!(matches!(null.applies_when, AppliesWhenField::Null));
        assert!(missing.applies_when.stored_value().is_none());
        assert!(null.applies_when.stored_value().is_none());
    }

    #[test]
    fn selectors_normalize_and_sort() {
        let value = parsed(json!({
            "paths": ["src/b.rs", "src/a.rs"],
            "commands": ["cargo   test", "cargo build"],
            "agents": ["grok", "codex"]
        }));
        assert_eq!(value.paths, ["src/a.rs", "src/b.rs"]);
        assert_eq!(value.commands, ["cargo build", "cargo test"]);
        assert_eq!(value.agents, ["codex", "grok"]);
        assert_eq!(
            parsed(json!({"paths":["src/b.rs","src/a.rs"]})),
            parsed(json!({"paths":["src/a.rs","src/b.rs"]}))
        );
        assert_eq!(
            parsed(json!({"commands":["cargo   test"]})).commands,
            ["cargo test"]
        );
        assert_eq!(parsed(json!({"paths":["src/"]})).paths, ["src/"]);
        let bytes = "é".repeat(64);
        assert_eq!(bytes.len(), 128);
        assert_eq!(parsed(json!({"paths":[bytes]})).paths.len(), 1);
        let exact = sized(128, 119);
        assert_eq!(serde_json::to_vec(&exact).unwrap().len(), 2048);
        parsed(exact);
    }

    #[test]
    fn applies_when_rejects_invalid_inputs() {
        let cases = [
            (json!({}), "expected a nonempty selector object"),
            (json!({"versions":["1"]}), "unknown selector"),
            (json!({"paths":[]}), "expected 1 to 8 strings"),
            (
                json!({"paths":["a","b","c","d","e","f","g","h","i"]}),
                "expected 1 to 8 strings",
            ),
            (json!({"paths":[""]}), "invalid selector text"),
            (json!({"paths":[" src/a.rs"]}), "invalid selector text"),
            (json!({"paths":["src/\ta.rs"]}), "invalid selector text"),
            (json!({"commands":["   "]}), "invalid selector text"),
            (json!({"paths":["a".repeat(129)]}), "invalid selector text"),
            (json!({"paths":["é".repeat(65)]}), "invalid selector text"),
            (json!({"paths":["src//"]}), "invalid relative path"),
            (json!({"paths":["../a"]}), "invalid relative path"),
            (json!({"paths":["C:/a"]}), "invalid relative path"),
            (json!({"paths":["a","a"]}), "duplicate selector"),
            (
                json!({"commands":["cargo  test","cargo test"]}),
                "duplicate selector",
            ),
            (json!({"agents":["Codex"]}), "unknown agent"),
            (
                json!({"paths":["token=abc"]}),
                "selector contains sensitive text",
            ),
        ];
        for (value, reason) in cases {
            assert_eq!(
                invalid(value),
                format!("Invalid applies_when: {reason}."),
                "{reason}"
            );
        }
        assert_eq!("é".repeat(65).len(), 130);
        let mut over = sized(128, 119);
        let commands = over.get_mut("commands").unwrap().as_array_mut().unwrap();
        commands[0] = Value::String(format!("{}x", commands[0].as_str().unwrap()));
        assert_eq!(serde_json::to_vec(&over).unwrap().len(), 2049);
        assert_eq!(
            invalid(over),
            "Invalid applies_when: object exceeds 2048 bytes."
        );
    }

    #[test]
    fn wrong_json_types_stay_serde_errors() {
        for value in [
            json!({"kind":"note","title":"t","summary":"s","applies_when":"nope"}),
            json!({"kind":"note","title":"t","summary":"s","applies_when":{"paths":null}}),
            json!({"kind":"note","title":"t","summary":"s","applies_when":{"paths":[1]}}),
            json!({"kind":"note","title":"t","summary":"s","applies_when":[]}),
        ] {
            let text = save(value).expect_err("type");
            assert!(
                text.contains("invalid type") && !text.contains("Invalid applies_when:"),
                "{text}"
            );
        }
    }

    /// Eight distinct strings of each length. Identical lengths keep the compact JSON size.
    fn sized(path_len: usize, command_len: usize) -> Value {
        let many = |unit: &str, len: usize| -> Vec<String> {
            (0..8)
                .map(|index| format!("{}{index}", unit.repeat(len - 1)))
                .collect()
        };
        json!({
            "paths": many("a", path_len),
            "commands": many("b", command_len),
        })
    }

    #[test]
    fn a_selector_no_entity_answers_matches_no_entity() {
        let entity = |kind, name: &str| Entity {
            kind,
            name: name.into(),
        };
        let entities = [
            entity(EntityKind::File, "crates/store/src/memory.rs"),
            entity(EntityKind::Module, "crates/store/src"),
            entity(EntityKind::Command, "cargo test -p"),
        ];
        let missed = |value| parsed(value).matches_no_entity(&entities);
        assert!(!missed(json!({"paths":["crates/store/src/memory.rs"]})));
        assert!(!missed(json!({"paths":["crates/store/"]})));
        assert!(!missed(json!({"paths":["crates/store/src/a.rs"]})));
        assert!(!missed(json!({"commands":["cargo test"]})));
        assert!(!missed(json!({"agents":["codex"]})));
        assert!(missed(json!({"paths":["apps/web/app.ts"]})));
        assert!(missed(json!({"commands":["npm test"]})));
        assert!(missed(
            json!({"paths":["crates/store/src/memory.rs"],"commands":["npm test"]})
        ));
        assert!(parsed(json!({"paths":["a.rs"]})).matches_no_entity(&[]));
        // A symbol pushes the note on any file that reads it, and then the path is checked.
        let symbol = [entity(EntityKind::Symbol, "save_from_session")];
        assert!(!parsed(json!({"paths":["apps/web/app.ts"]})).matches_no_entity(&symbol));
        assert!(parsed(json!({"commands":["npm test"]})).matches_no_entity(&symbol));
    }
}
