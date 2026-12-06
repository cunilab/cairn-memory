use super::entities;
use crate::capture::{ChatKind, WorkContext, redact_sensitive_content};
use crate::error::Error;
use crate::memory::identity::{evidence_hash, identity_hash, normalize_evidence};
use crate::memory::kind::{expires_at, resolve_scope};
use crate::memory::validate::{validate_quality, validate_save};
use crate::memory::{
    AppliesWhenField, Context, Entity, EntityKind, Fields, Kind, SaveInput, Scope,
};

/// Who is saving. Only the system path may write a handoff.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Agent,
    System,
}

pub const CHAT_PREFERENCE_ERROR: &str = "A preference is always personal. Save it without a project to keep it in this chat, or save shared project knowledge as a note, rule, decision, gotcha, procedure, or fact with the project.";

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::System => "system",
        }
    }
}

impl std::str::FromStr for Origin {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "agent" => Ok(Self::Agent),
            "system" => Ok(Self::System),
            other => Err(format!("unknown origin `{other}`")),
        }
    }
}

/// A validated, redacted and derived memory, ready for the store to insert.
#[derive(Clone, Debug, PartialEq)]
pub struct NewMemory {
    pub chat_id_hash: Option<crate::capture::ChatHash>,
    pub chat_candidate: bool,
    /// Saved from a chat, including a chat save shared into a project.
    pub from_chat: bool,
    pub kind: Kind,
    pub scope: Scope,
    /// A personal memory that applies only in the project or chat it was saved in.
    pub applies_here: bool,
    /// Missing until a correction inherits. Null and a value are explicit.
    pub applies_when: AppliesWhenField,
    pub origin: Origin,
    pub title: String,
    pub summary: String,
    pub reason: String,
    pub detail: Option<String>,
    pub fields: Fields,
    pub evidence: Vec<String>,
    pub evidence_hash: String,
    pub identity_hash: String,
    pub context: Context,
    pub entities: Vec<Entity>,
    pub expires_at: Option<i64>,
    pub supersedes: Option<String>,
    pub contradicts: Option<String>,
}

impl NewMemory {
    /// Keep exact duplicates within one chat, including across export and rewrite.
    pub fn tag_chat(&mut self, hash: crate::capture::ChatHash, candidate: bool) {
        self.identity_hash = crate::id::sha256_hex(&["chat", hash.as_str(), &self.identity_hash]);
        self.chat_id_hash = Some(hash);
        self.chat_candidate = candidate;
    }
}

/// Preparation for system saves and callers that still enforce the legacy quality gate.
pub fn prepare_save(
    input: SaveInput,
    work: &WorkContext,
    has_project: bool,
    origin: Origin,
    now: i64,
) -> Result<NewMemory, Error> {
    prepare(
        input,
        work,
        has_project,
        origin,
        now,
        origin == Origin::Agent,
    )
}

/// Prepare an explicit agent save for advisory coaching after normal validation.
pub fn prepare_coached_save(
    input: SaveInput,
    work: &WorkContext,
    has_project: bool,
    now: i64,
) -> Result<NewMemory, Error> {
    prepare(input, work, has_project, Origin::Agent, now, false)
}

fn prepare(
    input: SaveInput,
    work: &WorkContext,
    has_project: bool,
    origin: Origin,
    now: i64,
    strict_quality: bool,
) -> Result<NewMemory, Error> {
    let chat_project = work.chat.is_some() && origin == Origin::Agent && has_project;
    if chat_project && input.kind == Kind::Preference {
        return Err(Error::validation(CHAT_PREFERENCE_ERROR));
    }
    let redact = |text: &str| redact_sensitive_content(text.trim());
    let fields =
        Fields::parse(input.kind, input.fields.clone())?.map_text(redact_sensitive_content);
    let input = SaveInput {
        title: redact(&input.title),
        summary: redact(&input.summary),
        reason: redact(&input.reason),
        detail: input.detail.as_deref().map(redact_sensitive_content),
        evidence: input.evidence.iter().map(|e| redact(e)).collect(),
        ..input
    };
    validate_save(&input, &fields, origin == Origin::System)?;
    if strict_quality {
        validate_quality(&input, &fields)?;
    }
    if input.supersedes.is_some() && input.supersedes == input.contradicts {
        return Err(Error::validation(
            "supersedes and contradicts must name different memories",
        ));
    }
    let scope = if chat_project {
        Scope::Project
    } else if work.chat.is_some() {
        Scope::Personal
    } else {
        resolve_scope(input.kind, input.scope, has_project)?
    };
    let evidence = normalize_evidence(&input.evidence);
    // A Library entry carries no checkout: repo, branch, worktree and commit belong to a project.
    let library = WorkContext::default();
    let checkout = if scope == Scope::Global {
        &library
    } else {
        work
    };
    let mut entities = entities::derive_with_evidence(
        &[
            input.title.as_str(),
            input.summary.as_str(),
            input.reason.as_str(),
            fields.text().as_str(),
        ],
        &evidence,
        checkout,
    );
    // Rules carry their acronyms as key terms, so a query naming one finds the rule exactly.
    if input.kind == Kind::Rule {
        for term in entities::acronym_terms(&format!("{} {}", input.title, input.summary)) {
            if entities.len() >= entities::ENTITY_CAP {
                break;
            }
            if !entities
                .iter()
                .any(|entity| entity.kind == EntityKind::Term && entity.name == term)
            {
                entities.push(Entity {
                    kind: EntityKind::Term,
                    name: term,
                });
            }
        }
    }
    let mut new = NewMemory {
        chat_id_hash: None,
        chat_candidate: false,
        from_chat: work.chat.is_some(),
        kind: input.kind,
        scope,
        applies_here: scope == Scope::Personal
            && (has_project || work.chat.is_some())
            && !matches!(input.kind, Kind::Rule | Kind::Preference),
        applies_when: input.applies_when.clone(),
        origin,
        identity_hash: identity_hash(input.kind, &input.title, &input.summary, &fields.to_json()),
        evidence_hash: evidence_hash(&evidence),
        title: input.title,
        summary: input.summary,
        reason: input.reason,
        detail: input.detail,
        fields,
        evidence,
        context: if scope == Scope::Global {
            Context::default()
        } else {
            Context {
                repo: work.repository.clone(),
                branch: work.branch.clone(),
                worktree: work.worktree.clone(),
                commit: work.commit.clone(),
            }
        },
        entities,
        expires_at: expires_at(input.kind, origin == Origin::System, scope, now),
        supersedes: input.supersedes,
        contradicts: input.contradicts,
    };
    if let Some(chat) = &work.chat {
        let candidate = chat.kind == ChatKind::Group;
        if scope == Scope::Personal {
            new.tag_chat(chat.chat_id_hash.clone(), candidate);
        } else {
            new.chat_candidate = candidate;
        }
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(value: serde_json::Value) -> SaveInput {
        serde_json::from_value(value).expect("shape")
    }

    fn ok(value: serde_json::Value, has_project: bool) -> NewMemory {
        prepare_save(
            input(value),
            &WorkContext::default(),
            has_project,
            Origin::Agent,
            1_000,
        )
        .expect("valid")
    }

    #[test]
    fn rule_defaults_to_project_and_redacts_before_hashing() {
        let a = ok(
            json!({"kind":"rule","title":"No secrets in logs","summary":"token=abc123 never logged by any service","reason":"audit finding"}),
            true,
        );
        assert_eq!(a.scope, Scope::Project);
        assert!(!a.summary.contains("abc123"));
        let b = ok(
            json!({"kind":"rule","title":"No secrets in logs","summary":"token=zzz999 never logged by any service","reason":"audit finding"}),
            true,
        );
        assert_eq!(
            a.identity_hash, b.identity_hash,
            "identity is taken after redaction"
        );
        let personal = ok(
            json!({"kind":"rule","title":"No secrets in logs","summary":"Secrets never reach the log output.","reason":"audit finding"}),
            false,
        );
        assert_eq!(personal.scope, Scope::Personal);
    }

    #[test]
    fn note_expires_and_needs_no_reason_but_a_decision_does() {
        let note = ok(
            json!({"kind":"note","title":"A short-lived note","summary":"Something worth remembering for a while."}),
            true,
        );
        assert_eq!((note.scope, note.expires_at), (Scope::Personal, None));
        let err = prepare_save(
            input(
                json!({"kind":"decision","title":"Use one queue","summary":"Jobs run through one Postgres table."}),
            ),
            &WorkContext::default(),
            false,
            Origin::Agent,
            0,
        );
        assert!(matches!(err, Err(Error::Validation(m)) if m.contains("reason")));
    }

    #[test]
    fn wrong_or_unknown_fields_are_rejected() {
        let t = "A long enough title";
        let s = "A summary that says what is true.";
        for (value, needle) in [
            (
                json!({"kind":"fact","title":t,"summary":s,"reason":"because it is","fields":{"symptom":"x"}}),
                "symptom",
            ),
            (
                json!({"kind":"fact","title":t,"summary":s,"reason":"because it is","fields":"x"}),
                "object",
            ),
            (
                json!({"kind":"handoff","title":t,"summary":s,"reason":"because it is"}),
                "system",
            ),
            (
                json!({"kind":"preference","title":t,"summary":s,"reason":"because it is","scope":"project"}),
                "personal",
            ),
            (
                json!({"kind":"fact","title":t,"summary":s,"reason":"because it is","scope":"project"}),
                "initialized",
            ),
            (
                json!({"kind":"fact","title":"x".repeat(201),"summary":s,"reason":"because it is"}),
                "title",
            ),
            (
                json!({"kind":"fact","title":t,"summary":s,"reason":"because it is","evidence":vec!["e"; 21]}),
                "evidence",
            ),
            (
                json!({"kind":"fact","title":t,"summary":s,"reason":"because it is","supersedes":"a","contradicts":"a"}),
                "different",
            ),
            (
                json!({"kind":"procedure","title":t,"summary":s,"reason":"because it is","fields":{"steps":vec!["a"; 21]}}),
                "steps",
            ),
            (
                json!({"kind":"fact","title":t,"summary":s,"reason":"because it is","fields":{"source":"x".repeat(1001)}}),
                "source",
            ),
        ] {
            let result = serde_json::from_value::<SaveInput>(value)
                .map_err(|e| Error::validation(e.to_string()))
                .and_then(|i| prepare_save(i, &WorkContext::default(), false, Origin::Agent, 0));
            match result {
                Err(Error::Validation(message)) => {
                    assert!(message.contains(needle), "{message} lacks {needle}")
                }
                other => panic!("expected {needle} rejection, got {other:?}"),
            }
        }
        assert!(
            serde_json::from_value::<SaveInput>(
                json!({"kind":"fact","title":"t","summary":"s","bogus":1})
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_agent_quality_gate_does_not_apply_to_coached_or_system_saves() {
        let thin = json!({"kind":"gotcha","title":"t","summary":"s","reason":"r"});
        let agent = prepare_save(
            input(thin.clone()),
            &WorkContext::default(),
            false,
            Origin::Agent,
            0,
        );
        assert!(matches!(agent, Err(Error::Quality(m)) if m.starts_with("title:")));
        assert!(
            prepare_coached_save(input(thin.clone()), &WorkContext::default(), false, 0).is_ok()
        );
        let system = prepare_save(
            input(thin),
            &WorkContext::default(),
            false,
            Origin::System,
            0,
        )
        .expect("system");
        assert_eq!(system.origin, Origin::System);
    }

    #[test]
    fn system_origin_may_write_a_handoff() {
        let handoff = prepare_save(
            input(json!({"kind":"handoff","title":"t","summary":"s","reason":"r","fields":{"next_steps":["a"]}})),
            &WorkContext::default(), false, Origin::System, 0,
        ).expect("system handoff");
        assert_eq!(handoff.expires_at, None);
    }
}
