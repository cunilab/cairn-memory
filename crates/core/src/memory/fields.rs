use super::model::Kind;
use crate::error::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Every per-kind struct omits empty values when serialized, so the stored object stays minimal.
/// `default` beside `skip_serializing_if` is what makes ts-rs type the key as optional (`key?:`).
macro_rules! fields_struct {
    ($name:ident { $($(#[$attr:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        #[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
        #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name {
            $(#[serde(default, skip_serializing_if = "is_empty")] $(#[$attr])* pub $field: $ty,)*
        }
    };
}

trait Blank {
    fn blank(&self) -> bool;
}
impl Blank for String {
    fn blank(&self) -> bool {
        self.is_empty()
    }
}
impl Blank for Vec<String> {
    fn blank(&self) -> bool {
        self.is_empty()
    }
}
fn is_empty<T: Blank>(value: &T) -> bool {
    value.blank()
}

/// The handoff this one replaced, when that handoff was written by another session after this one started.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacedHandoff {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub task: String,
}

impl Blank for ReplacedHandoff {
    fn blank(&self) -> bool {
        self.id.is_empty()
    }
}

fn label(
    out: &mut Vec<(&'static str, &'static str, String)>,
    key: &'static str,
    name: &'static str,
    text: &str,
) {
    if !text.is_empty() {
        out.push((key, name, text.to_owned()));
    }
}

fields_struct!(Decision { context: String, alternatives: Vec<String>, consequences: String });
fields_struct!(Rule { exceptions: String });
fields_struct!(Gotcha {
    symptom: String,
    cause: String,
    fix: String
});
// `steps` is ordered.
fields_struct!(Procedure { steps: Vec<String>, when: String });
fields_struct!(Fact { source: String });
fields_struct!(Preference { example: String });
fields_struct!(Note {});
fields_struct!(Handoff {
    next_steps: Vec<String>,
    open_questions: Vec<String>,
    files: Vec<String>,
    dead_ends: Vec<String>,
    replaced_handoff: ReplacedHandoff
});
fields_struct!(StatusFields {});

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Text,
    List,
    Object,
}

/// `(key, how its value is shaped)`.
const DECISION_FIELDS: &[(&str, FieldKind)] = &[
    ("context", FieldKind::Text),
    ("alternatives", FieldKind::List),
    ("consequences", FieldKind::Text),
];
const RULE_FIELDS: &[(&str, FieldKind)] = &[("exceptions", FieldKind::Text)];
const GOTCHA_FIELDS: &[(&str, FieldKind)] = &[
    ("symptom", FieldKind::Text),
    ("cause", FieldKind::Text),
    ("fix", FieldKind::Text),
];
const PROCEDURE_FIELDS: &[(&str, FieldKind)] =
    &[("steps", FieldKind::List), ("when", FieldKind::Text)];
const FACT_FIELDS: &[(&str, FieldKind)] = &[("source", FieldKind::Text)];
const PREFERENCE_FIELDS: &[(&str, FieldKind)] = &[("example", FieldKind::Text)];
const NOTE_FIELDS: &[(&str, FieldKind)] = &[];
const HANDOFF_FIELDS: &[(&str, FieldKind)] = &[
    ("next_steps", FieldKind::List),
    ("open_questions", FieldKind::List),
    ("files", FieldKind::List),
    ("dead_ends", FieldKind::List),
    ("replaced_handoff", FieldKind::Object),
];
const STATUS_FIELDS_SPEC: &[(&str, FieldKind)] = &[];

fn field_spec(kind: Kind) -> &'static [(&'static str, FieldKind)] {
    match kind {
        Kind::Decision => DECISION_FIELDS,
        Kind::Rule => RULE_FIELDS,
        Kind::Gotcha => GOTCHA_FIELDS,
        Kind::Procedure => PROCEDURE_FIELDS,
        Kind::Fact => FACT_FIELDS,
        Kind::Preference => PREFERENCE_FIELDS,
        Kind::Note => NOTE_FIELDS,
        Kind::Handoff => HANDOFF_FIELDS,
        Kind::Status => STATUS_FIELDS_SPEC,
    }
}

fn kind_title(kind: Kind) -> &'static str {
    match kind {
        Kind::Decision => "Decision",
        Kind::Rule => "Rule",
        Kind::Gotcha => "Gotcha",
        Kind::Procedure => "Procedure",
        Kind::Fact => "Fact",
        Kind::Preference => "Preference",
        Kind::Note => "Note",
        Kind::Handoff => "Handoff",
        Kind::Status => "Status",
    }
}

fn field_list(spec: &[(&str, FieldKind)]) -> String {
    if spec.is_empty() {
        return "none".to_owned();
    }
    spec.iter()
        .map(|(key, kind)| match kind {
            FieldKind::List => format!("{key} (list of texts)"),
            FieldKind::Text => format!("{key} (text)"),
            FieldKind::Object => format!("{key} (object)"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_text_list(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string))
}

fn check_field_shape(kind: Kind, value: &Value) -> Result<(), Error> {
    let Some(object) = value.as_object() else {
        return Ok(());
    };
    let spec = field_spec(kind);
    for (key, item) in object {
        let Some((_, shape)) = spec.iter().find(|(name, _)| *name == key) else {
            return Err(shape_error(
                kind,
                &format!("\"{key}\" is not a {} field", kind.as_str()),
                true,
            ));
        };
        let ok = match shape {
            FieldKind::List => is_text_list(item),
            FieldKind::Text => item.is_string(),
            FieldKind::Object => item.is_object(),
        };
        if !ok {
            let problem = match shape {
                FieldKind::List => {
                    format!("{key} must be a list of texts, like [\"first\", \"second\"]")
                }
                FieldKind::Text => format!("{key} must be text"),
                FieldKind::Object => format!("{key} must be an object"),
            };
            return Err(shape_error(kind, &problem, false));
        }
    }
    Ok(())
}

fn shape_error(kind: Kind, problem: &str, unknown: bool) -> Error {
    let more = if unknown {
        " Put anything else in detail."
    } else {
        ""
    };
    Error::validation(format!(
        "fields for {}: {problem}. {} fields: {}.{more}",
        kind.as_str(),
        kind_title(kind),
        field_list(field_spec(kind)),
    ))
}

/// Serialize only; the kind travels in `Memory::kind`.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Fields {
    Decision(Decision),
    Rule(Rule),
    Gotcha(Gotcha),
    Procedure(Procedure),
    Fact(Fact),
    Preference(Preference),
    Note(Note),
    Handoff(Handoff),
    Status(StatusFields),
}

impl Fields {
    /// Normalize optional fields on explicit saves before the usual shape and length checks.
    pub fn normalize_save(kind: Kind, value: &mut Option<Value>) {
        let Some(object) = value.as_mut().and_then(Value::as_object_mut) else {
            return;
        };
        for &(key, shape) in field_spec(kind) {
            let Some(item) = object.get_mut(key) else {
                continue;
            };
            if shape == FieldKind::Text
                && let Some(items) = item.as_array()
                && let Some(texts) = items.iter().map(Value::as_str).collect::<Option<Vec<_>>>()
            {
                *item = Value::String(texts.join("; "));
            }
            if item.as_str().is_some_and(|text| text.trim().is_empty())
                || item.as_array().is_some_and(Vec::is_empty)
            {
                object.remove(key);
            }
        }
    }

    /// Wrong or unknown keys for the kind are a validation error (400).
    pub fn parse(kind: Kind, value: Option<Value>) -> Result<Self, Error> {
        let value = match value {
            None | Some(Value::Null) => Value::Object(Default::default()),
            Some(value @ Value::Object(_)) => value,
            Some(_) => return Err(Error::validation("fields must be an object")),
        };
        check_field_shape(kind, &value)?;
        let wrong = |error: serde_json::Error| {
            Error::validation(format!("fields for {}: {error}", kind.as_str()))
        };
        Ok(match kind {
            Kind::Decision => Self::Decision(serde_json::from_value(value).map_err(wrong)?),
            Kind::Rule => Self::Rule(serde_json::from_value(value).map_err(wrong)?),
            Kind::Gotcha => Self::Gotcha(serde_json::from_value(value).map_err(wrong)?),
            Kind::Procedure => Self::Procedure(serde_json::from_value(value).map_err(wrong)?),
            Kind::Fact => Self::Fact(serde_json::from_value(value).map_err(wrong)?),
            Kind::Preference => Self::Preference(serde_json::from_value(value).map_err(wrong)?),
            Kind::Note => Self::Note(serde_json::from_value(value).map_err(wrong)?),
            Kind::Handoff => Self::Handoff(serde_json::from_value(value).map_err(wrong)?),
            Kind::Status => Self::Status(serde_json::from_value(value).map_err(wrong)?),
        })
    }

    /// True when `to_json()` is `{}`.
    pub fn is_empty(&self) -> bool {
        self.to_json().as_object().is_none_or(|o| o.is_empty())
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::Decision(_) => Kind::Decision,
            Self::Rule(_) => Kind::Rule,
            Self::Gotcha(_) => Kind::Gotcha,
            Self::Procedure(_) => Kind::Procedure,
            Self::Fact(_) => Kind::Fact,
            Self::Preference(_) => Kind::Preference,
            Self::Note(_) => Kind::Note,
            Self::Handoff(_) => Kind::Handoff,
            Self::Status(_) => Kind::Status,
        }
    }

    /// The bare per-kind object; empty strings and arrays are omitted.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Default::default()))
    }

    /// Each stored string on its own, with a stable key and a short label. Array items stay separate.
    pub fn labeled(&self) -> Vec<(&'static str, &'static str, String)> {
        let mut out = Vec::new();
        match self {
            Self::Decision(value) => {
                label(&mut out, "context", "Context", &value.context);
                for item in &value.alternatives {
                    label(&mut out, "alternatives", "Alternatives", item);
                }
                label(
                    &mut out,
                    "consequences",
                    "Consequences",
                    &value.consequences,
                );
            }
            Self::Rule(value) => label(&mut out, "exceptions", "Exceptions", &value.exceptions),
            Self::Gotcha(value) => {
                label(&mut out, "symptom", "Symptom", &value.symptom);
                label(&mut out, "cause", "Cause", &value.cause);
                label(&mut out, "fix", "Fix", &value.fix);
            }
            Self::Procedure(value) => {
                for item in &value.steps {
                    label(&mut out, "steps", "Steps", item);
                }
                label(&mut out, "when", "When", &value.when);
            }
            Self::Fact(value) => label(&mut out, "source", "Source", &value.source),
            Self::Preference(value) => label(&mut out, "example", "Example", &value.example),
            Self::Note(_) => {}
            Self::Status(_) => {}
            Self::Handoff(value) => {
                for item in &value.next_steps {
                    label(&mut out, "next_steps", "Next steps", item);
                }
                for item in &value.open_questions {
                    label(&mut out, "open_questions", "Open questions", item);
                }
                for item in &value.files {
                    label(&mut out, "files", "Files", item);
                }
                for item in &value.dead_ends {
                    label(&mut out, "dead_ends", "Dead ends", item);
                }
                if !value.replaced_handoff.id.is_empty() {
                    label(
                        &mut out,
                        "replaced_handoff",
                        "Replaced handoff",
                        &format!(
                            "{} ({})",
                            value.replaced_handoff.task, value.replaced_handoff.id
                        ),
                    );
                }
            }
        }
        out
    }

    /// All text values in key order, one per line. Used for embedding text and search.
    pub fn text(&self) -> String {
        fn collect(value: &Value, out: &mut Vec<String>) {
            match value {
                Value::String(text) => out.push(text.clone()),
                Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
                Value::Object(map) => map.values().for_each(|item| collect(item, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        collect(&self.to_json(), &mut out);
        out.join("\n")
    }

    /// Applies `f` to every string, for redaction.
    pub fn map_text(self, f: impl Fn(&str) -> String) -> Self {
        let kind = self.kind();
        let mut value = self.to_json();
        fn walk(value: &mut Value, f: &dyn Fn(&str) -> String) {
            match value {
                Value::String(text) => *text = f(text),
                Value::Array(items) => items.iter_mut().for_each(|item| walk(item, f)),
                Value::Object(map) => map.values_mut().for_each(|item| walk(item, f)),
                _ => {}
            }
        }
        walk(&mut value, &f);
        // The shape came from this kind's own serializer, so it parses back.
        Self::parse(kind, Some(value)).unwrap_or(self)
    }
}

#[cfg(test)]
mod tests;
