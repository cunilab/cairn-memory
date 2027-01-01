use super::hook_events::OrderedIntent;
use super::v2::older::OldAsker;
use crate::AppState;
use crate::auth::{Agent, Caller, DeviceCaller, token};
use crate::error::{ApiError, ApiResult};
use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use cairn_core::account::{ClientKind, version_older};
use cairn_core::capture::{ChatContext, WorkContext, redact_sensitive_content};
use cairn_core::instructions::MAX_INSTRUCTION_BYTES;
use cairn_core::memory::{Kind, Relation, Scope};
use cairn_core::project::model::TEST_PROJECT_ABOUT;
use cairn_core::retrieve::brief::{BriefBudget, PROMPT_MAX_BYTES, TOPIC_MAX_BYTES};
use cairn_core::retrieve::command::ERROR_TAIL_MAX_BYTES;
use cairn_core::retrieve::filter::Filter;
use cairn_core::retrieve::graph::{Graph, GraphFilter};
use cairn_core::retrieve::pack::{BUDGET_DEFAULT, Cards};
use cairn_core::retrieve::prompt::{PROMPT_QUERY_MAX_BYTES, sentences, should_recall};
use cairn_store::hook_events::Writer;
use cairn_store::retrieve::{BriefFrom, RecallFacts};
use cairn_store::rule_cards::{Receipt, RuleCards};
use cairn_store::usage::Lookup;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_LIMIT: usize = 20;
const RECALL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(750);
/// The hook gives up on its new-rules request after 1 s, and a connection on a remote server
/// spends part of that before the request arrives. An answer that commits after the client left
/// would mark a card shown that the session never saw, so this route stops well before.
const NEW_RULES_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(400);

/// `CAIRN_TEST_RECALL_TIMEOUT_MS` replaces a recall deadline in a debug build only, so a test
/// on a starved machine is not run against the product's deadline. A release build ignores it.
fn recall_deadline() -> std::time::Duration {
    deadline_from(RECALL_TIMEOUT, test_override())
}

fn new_rules_deadline() -> std::time::Duration {
    deadline_from(NEW_RULES_TIMEOUT, test_override())
}

fn test_override() -> Option<String> {
    cfg!(debug_assertions)
        .then(|| std::env::var("CAIRN_TEST_RECALL_TIMEOUT_MS").ok())
        .flatten()
}

fn deadline_from(
    default: std::time::Duration,
    test_override: Option<String>,
) -> std::time::Duration {
    test_override
        .and_then(|ms| ms.parse().ok())
        .filter(|_| cfg!(debug_assertions))
        .map_or(default, std::time::Duration::from_millis)
}
const SENTENCE_EMBED_MAX_BYTES: usize = 240;
/// Keeps the short inputs in a batch with less model padding on mixed-length prompts.
const SHORT_SENTENCE_BYTES: usize = 85;
/// Require independent title evidence for a paraphrase with no shared lexemes.
const PARAPHRASE_TITLE_COSINE_MIN: f32 = 0.38;
/// Command-recall input byte bound. A longer command fact is omitted by the hook and refused here.
const COMMAND_RECALL_MAX_BYTES: usize = 800;

/// The current request's integration, and only when the client says it is the hook.
fn hook_agent(headers: &HeaderMap) -> Option<String> {
    let info = super::instructions::client_info(headers)?;
    if info.kind != Some(ClientKind::Hook) {
        return None;
    }
    info.agent
}

/// A client before 0.1.24 drops a prompt note over 300 bytes instead of printing it.
fn prompt_max_bytes(headers: &HeaderMap) -> usize {
    let version = super::instructions::client_info(headers).and_then(|info| info.version);
    match version {
        Some(version) if !version_older(&version, "0.1.24") => PROMPT_MAX_BYTES,
        _ => TOPIC_MAX_BYTES,
    }
}

fn five() -> usize {
    5
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    query: String,
    #[serde(default)]
    kind: Option<Kind>,
    #[serde(default = "five")]
    limit: usize,
    /// Tokens (about bytes / 4), clamped to 200..=4000; default 1,200.
    #[serde(default)]
    budget: Option<usize>,
    #[serde(default)]
    context: Option<WorkContext>,
    /// Calibration only: honoured when the server runs with `CAIRN_DEBUG_SCORES=1`.
    #[serde(default)]
    debug: bool,
    /// Replaces the 0.05 vote coefficient for this response. Honoured only with `debug` and
    /// `CAIRN_DEBUG_SCORES=1`. Omitted from the agent tool schema.
    #[serde(default)]
    vote_coeff: Option<f32>,
    /// Replaces the 0.02 proof coefficient for this response. Same gate as `vote_coeff`.
    #[serde(default)]
    proof_coeff: Option<f32>,
    /// Inclusive ISO date or timestamp. Not read from the query text.
    #[serde(default)]
    recorded_from: Option<String>,
    /// Inclusive ISO date or timestamp. A bare date is the end of that UTC day.
    #[serde(default)]
    recorded_to: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    version: Option<String>,
    /// Extra projects to search. The caller must be a member of each. At most 5.
    #[serde(default)]
    projects: Vec<String>,
}

#[derive(Deserialize)]
pub struct Brief {
    session_id: Option<String>,
    ordered: Option<OrderedIntent>,
    #[serde(default)]
    context: Option<WorkContext>,
    #[serde(default)]
    recent_files: Vec<String>,
    #[serde(default)]
    extended_brief: bool,
    #[serde(default)]
    rules_space: bool,
    /// The host compacted the chat and is asking for the brief again.
    #[serde(default)]
    compact: bool,
    /// A hook repeating a first brief that may not have reached its session (with `compact`).
    #[serde(default)]
    retry: bool,
}

#[derive(Deserialize)]
pub struct Topic {
    path: String,
    session_id: Option<String>,
    #[serde(default)]
    context: Option<WorkContext>,
}

#[derive(Deserialize)]
pub struct GraphQuery {
    scope: Option<Scope>,
    #[serde(rename = "projectId", alias = "project_id")]
    project_id: Option<String>,
    relation: Option<Relation>,
    cap: Option<usize>,
}

/// The query vector, when the embedding model is loaded and free; otherwise lexical and entity
/// recall carry the search.
async fn vector(state: &AppState, query: &str) -> Option<Vec<f32>> {
    match &state.embeddings {
        Some(model) => model.query(query).await,
        None => None,
    }
}

async fn confirms_text(state: &AppState, text: &str, query: &[f32]) -> Option<bool> {
    vector(state, text).await.map(|text| {
        text.iter().zip(query).map(|(a, b)| a * b).sum::<f32>() >= PARAPHRASE_TITLE_COSINE_MIN
    })
}

/// The prompt's vector, and with two or more scorable sentences each distinct sentence with its
/// own. Short and long sentences use separate batches, apart from the whole prompt.
async fn prompt_vectors(
    state: &AppState,
    prompt: &str,
) -> (Option<Vec<f32>>, Vec<(String, Option<Vec<f32>>)>) {
    let whole = vector(state, prompt).await;
    let mut parts = sentences(prompt);
    if parts.len() < 2 {
        return (whole, Vec::new());
    }
    let mut seen = std::collections::HashSet::new();
    parts.retain(|part| seen.insert(*part));
    let mut vectors = std::collections::HashMap::new();
    if let Some(model) = &state.embeddings {
        let mut texts: Vec<_> = parts
            .iter()
            .map(|part| sentence_embedding_text(part))
            .collect();
        texts.sort_unstable_by_key(|text| (text.len(), *text));
        texts.dedup();
        let (short, long) =
            texts.split_at(texts.partition_point(|text| text.len() <= SHORT_SENTENCE_BYTES));
        for batch in [short, long].into_iter().filter(|batch| !batch.is_empty()) {
            if let Some(embeddings) = model.queries(batch).await {
                vectors.extend(batch.iter().copied().zip(embeddings));
            }
        }
    }
    let parts = parts
        .into_iter()
        .map(|part| {
            (
                part.to_owned(),
                vectors.get(sentence_embedding_text(part)).cloned(),
            )
        })
        .collect();
    (whole, parts)
}

fn sentence_embedding_text(sentence: &str) -> &str {
    &sentence[..sentence.floor_char_boundary(SENTENCE_EMBED_MAX_BYTES)]
}

/// `/search`: cards, not rows.
pub async fn search(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<Search>,
) -> Result<Json<Value>, ApiError> {
    let account = &caller.account;
    let context = match body.context {
        Some(context) => Some(chat_project(&state, &account.person_id, context).await?),
        None => None,
    };
    let recorded_from = body
        .recorded_from
        .as_deref()
        .map(|value| cairn_core::retrieve::filter::parse_recorded(value, false))
        .transpose()
        .map_err(ApiError::invalid)?;
    let recorded_to = body
        .recorded_to
        .as_deref()
        .map(|value| cairn_core::retrieve::filter::parse_recorded(value, true))
        .transpose()
        .map_err(ApiError::invalid)?;
    if recorded_from.is_some_and(|from| recorded_to.is_some_and(|to| from > to)) {
        return Err(ApiError::invalid(
            "recorded_from must not be after recorded_to",
        ));
    }
    let branch = body
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    if branch.is_some_and(|branch| branch.len() > 200 || branch.contains('\0')) {
        return Err(ApiError::invalid("branch must be at most 200 characters"));
    }
    let version = body
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if version.is_some_and(|version| version.len() > 40 || version.contains('\0')) {
        return Err(ApiError::invalid("version must be at most 40 characters"));
    }
    if body.projects.len() > 5 {
        return Err(ApiError::invalid("projects accepts at most 5"));
    }
    let mut projects = Vec::new();
    for id in &body.projects {
        let id = id.trim();
        if id.is_empty() || id.len() > 128 || id.contains('\0') {
            return Err(ApiError::invalid("a project id is empty or too long"));
        }
        if !projects.iter().any(|have| have == id) {
            projects.push(id.to_owned());
        }
    }
    let here = context.clone().unwrap_or_default();
    if let Some(old) = OldAsker::of(&state, &caller, None, &here).await? {
        let times = (recorded_from, recorded_to);
        let limit = body.limit.clamp(1, MAX_LIMIT);
        let cards = old
            .search(
                &state,
                &body.query,
                body.kind,
                projects,
                times,
                limit,
                body.budget,
            )
            .await?;
        return Ok(Json(json!(cards)));
    }
    let vector = vector(&state, &body.query).await;
    let filter = Filter {
        kind: body.kind,
        context,
        recorded_from,
        recorded_to,
        branch: branch.map(str::to_owned),
        version: version.map(str::to_owned),
        projects,
        ..Filter::default()
    };
    if let Some(coeff) = body.vote_coeff
        && !coeff.is_finite()
    {
        return Err(ApiError::invalid("vote_coeff must be finite"));
    }
    if let Some(coeff) = body.proof_coeff
        && !coeff.is_finite()
    {
        return Err(ApiError::invalid("proof_coeff must be finite"));
    }
    // The grid overrides one response. Anything else, including a debug flag with no
    // coefficients, keeps today's path.
    let debug_weights = body.debug
        && state.debug_scores
        && (body.vote_coeff.is_some() || body.proof_coeff.is_some());
    if body.debug && state.debug_scores && !debug_weights {
        let trace = state
            .store
            .score_trace(&account.person_id, &body.query, vector.as_deref(), &filter)
            .await?;
        return Ok(Json(json!({"trace": trace})));
    }
    let limit = body.limit.clamp(1, MAX_LIMIT);
    let budget = body.budget.unwrap_or(BUDGET_DEFAULT);
    let cards: Cards = if debug_weights {
        state
            .store
            .search_weighted(
                &account.person_id,
                &body.query,
                vector.as_deref(),
                limit,
                budget,
                &filter,
                Some((
                    body.vote_coeff.unwrap_or(0.05),
                    body.proof_coeff.unwrap_or(0.02),
                )),
            )
            .await?
    } else {
        state
            .store
            .search_ranked(
                &account.person_id,
                &body.query,
                vector.as_deref(),
                limit,
                budget,
                &filter,
                None,
                async |title, summary, query| {
                    let matched = confirms_text(&state, title, query).await;
                    match (matched, summary) {
                        // A hit already over the ordinary cosine gate can corroborate from its summary.
                        (Some(false), Some(summary)) => confirms_text(&state, summary, query).await,
                        _ => matched,
                    }
                },
            )
            .await?
    };
    if debug_weights {
        return Ok(Json(json!(cards)));
    }
    let reply = json!(cards);
    let hits: Vec<cairn_store::trace::TraceHit> = cards
        .results
        .iter()
        .enumerate()
        .map(|(index, card)| cairn_store::trace::TraceHit {
            id: card.id.clone(),
            rank: (index + 1) as i32,
            channel: card.why.clone().unwrap_or_default(),
        })
        .collect();
    if let Err(error) = state
        .store
        .record_retrieval_trace(&account.person_id, &body.query, &hits)
        .await
    {
        eprintln!("retrieval trace not recorded: {error}");
    }
    record(
        &state,
        &account.person_id,
        Lookup::Search,
        &reply,
        !cards.results.is_empty(),
    )
    .await;
    Ok(Json(reply))
}

/// Counts one lookup for the dashboard: how big the answer was and whether it found anything.
/// A failure to count never fails the lookup.
async fn record(state: &AppState, person_id: &str, lookup: Lookup, reply: &Value, hit: bool) {
    let bytes = reply.to_string().len();
    if let Err(error) = state
        .store
        .record_retrieval(person_id, lookup, bytes, hit)
        .await
    {
        eprintln!("retrieval usage not recorded: {error}");
    }
}

pub(super) fn push_session_id(id: Option<&str>) -> Result<Option<&str>, ApiError> {
    if id.is_some_and(|id| id.trim().is_empty() || id.len() > 512 || id.contains('\0')) {
        return Err(ApiError::invalid(
            "session_id must be 1–512 bytes with no null bytes",
        ));
    }
    Ok(id)
}

pub(super) fn validate_chat_session(id: &str, chat: Option<&ChatContext>) -> Result<(), ApiError> {
    let chat_id = id.strip_prefix("hchat_").is_some_and(|value| {
        value.len() == 32
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    });
    if chat.is_some() != chat_id {
        return Err(ApiError::invalid("invalid Hermes chat session id"));
    }
    Ok(())
}

async fn chat_project(
    state: &AppState,
    person_id: &str,
    mut work: WorkContext,
) -> Result<WorkContext, ApiError> {
    if work.chat.is_some() {
        work.project_id = state
            .store
            .resolve_project(person_id, &work)
            .await?
            .project_id;
    }
    Ok(work)
}

async fn observe_ordered_run(
    state: &AppState,
    caller: &Caller,
    headers: &HeaderMap,
    session: &str,
    context: &WorkContext,
    intent: Option<&OrderedIntent>,
    recent_files: Option<&[String]>,
) -> Result<Option<Value>, ApiError> {
    let Some(intent) = intent else {
        return Ok(None);
    };
    let device = caller
        .device_id
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("device required"))?;
    let (proof, chain) = intent.checked()?;
    let writer = Writer {
        person: &caller.account.person_id,
        device,
        token: token(headers)?,
    };
    Ok(Some(
        state
            .store
            .observe_hook_run(writer, (proof, chain), session, context, recent_files)
            .await
            .map_err(super::hook_events::safe_error)?,
    ))
}

pub async fn brief(
    State(state): State<AppState>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<Brief>,
) -> Result<Json<Value>, ApiError> {
    let account = &caller.account;
    let mut context = body.context.unwrap_or_default();
    let resolved = state
        .store
        .resolve_project(&account.person_id, &context)
        .await?;
    if context.chat.is_some() {
        context.project_id.clone_from(&resolved.project_id);
    }
    let session_id = push_session_id(body.session_id.as_deref())?;
    let run_observation = if let Some(session_id) = session_id {
        validate_chat_session(session_id, context.chat.as_ref())?;
        if body.ordered.is_some() {
            observe_ordered_run(
                &state,
                &caller,
                &headers,
                session_id,
                &context,
                body.ordered.as_ref(),
                Some(&body.recent_files),
            )
            .await?
        } else {
            state
                .store
                .record_session_files(
                    &account.person_id,
                    session_id,
                    &context,
                    &body.recent_files,
                    resolved
                        .project_id
                        .as_deref()
                        .filter(|_| context.chat.is_none()),
                )
                .await?;
            None
        }
    } else {
        if body.ordered.is_some() {
            return Err(ApiError::invalid("ordered brief requires a session"));
        }
        None
    };
    let old = OldAsker::of(&state, &caller, session_id, &context).await?;
    let check = match (&context.project_id, &context.branch) {
        (Some(project), Some(branch)) if old.is_none() => {
            state
                .store
                .brief_check(&account.person_id, project, branch)
                .await?
        }
        _ => None,
    };
    let budget = if body.rules_space {
        BriefBudget::RulesSpace
    } else if body.extended_brief {
        BriefBudget::Extended
    } else {
        BriefBudget::Legacy
    };
    let mut reply = json!({"max_bytes": budget.max_bytes()});
    if let Some(observation) = run_observation {
        reply["run_observation"] = observation;
    }

    // With 0.2.0 a new rule comes with the next message.
    if session_id.is_some() && old.is_none() {
        reply["new_rules"] = json!(true);
        reply["rule_cards"] = json!(true);
    }
    let client = super::instructions::client_info(&headers);
    let kind = client.as_ref().and_then(|info| info.kind);
    let hermes = kind == Some(ClientKind::Hook)
        && client.as_ref().and_then(|info| info.agent.as_deref()) == Some("hermes");
    let version = client.as_ref().and_then(|info| info.version.as_deref());
    if context.chat.is_some() {
        reply["instructions"] = json!({
            "chat_instruction": state.store.chat_instruction().await?,
        });
    } else {
        // The texts the hook appends at start and sends at Stop, so it needs no other request.
        let instructions = state
            .store
            .effective_instructions(&account.person_id, context.project_id.as_deref())
            .await?;
        let mut session_instruction = instructions.session_instruction.text;
        // The Hermes project provider asks for just the instruction without a session id.
        if kind == Some(ClientKind::Hook) && (!hermes || session_id.is_none() && !body.compact) {
            super::instructions::append_update_reminder(
                &mut session_instruction,
                version,
                ' ',
                MAX_INSTRUCTION_BYTES,
            );
        }
        reply["instructions"] = json!({
            "session_instruction": session_instruction,
            "stop_nudge": instructions.stop_nudge.text,
        });
    }
    if let Some(check) = check {
        reply["check"] = json!(check);
    }
    let in_chat = context.chat.is_some();
    let brief_context = WorkContext {
        project_id: resolved.project_id.clone(),
        ..context
    };
    if let Some(project_id) = resolved.project_id {
        if let Some(name) = state
            .store
            .project_name(&account.person_id, &project_id)
            .await?
        {
            reply["project_name"] = json!(name);
        }
        reply["project_id"] = json!(project_id);
    }
    let brief = match &old {
        Some(old) => cairn_core::retrieve::brief::SessionBrief {
            text: old.opening(budget.max_bytes()).await?,
            ..Default::default()
        },
        None => {
            state
                .store
                .brief_from(
                    &account.person_id,
                    &brief_context,
                    session_id,
                    budget,
                    body.compact,
                    match kind {
                        _ if body.ordered.is_some() && body.retry && body.compact => {
                            BriefFrom::OrderedHookRetry
                        }
                        _ if body.ordered.is_some() => BriefFrom::OrderedHook,
                        Some(ClientKind::Mcp) => BriefFrom::Mcp,
                        Some(ClientKind::Hook) if body.retry && body.compact => {
                            BriefFrom::HookRetry
                        }
                        _ => BriefFrom::Hook,
                    },
                )
                .await?
        }
    };
    let hit = !brief.text.is_empty();
    let mut text = brief.text;
    // Existing MCP clients read only this field at initialize. Gateway prefetch also reads
    // the first chat brief, with its system-prompt instruction kept separate.
    if !body.compact && (kind == Some(ClientKind::Mcp) || hermes && in_chat) {
        super::instructions::append_update_reminder(&mut text, version, '\n', budget.max_bytes());
    }
    reply["brief"] = json!(text);
    if brief.pins_not_shown > 0 {
        reply["pins_not_shown"] = json!(brief.pins_not_shown);
    }
    record(&state, &account.person_id, Lookup::Brief, &reply, hit).await;
    if !in_chat {
        let current = reply["project_id"].as_str().map(str::to_owned);
        let projects: Vec<_> = state
            .store
            .list_projects(&account.person_id)
            .await?
            .into_iter()
            .filter(|project| {
                project.archived_at.is_none()
                    && current.as_deref() != Some(project.project_id.as_str())
                    && project.name.chars().count() >= 4
            })
            .take(50)
            .map(|project| {
                let about = if project.about.is_empty() && project.is_test {
                    TEST_PROJECT_ABOUT.to_owned()
                } else {
                    project.about
                };
                json!({"id": project.project_id, "name": project.name, "about": about})
            })
            .collect();
        if !projects.is_empty() {
            reply["projects"] = json!(projects);
        }
    }
    Ok(Json(reply))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRules {
    session_id: String,
    context: WorkContext,
}

pub async fn new_rules(
    State(state): State<AppState>,
    Agent(account): Agent,
    Json(body): Json<NewRules>,
) -> ApiResult<Value> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.context.chat.as_ref())?;
    if state.v2.is_some() {
        return Ok(Json(json!({"text": ""})));
    }
    let recall = async {
        let mut work = body.context;
        work.project_id = state
            .store
            .resolve_project(&account.person_id, &work)
            .await?
            .project_id;
        state
            .store
            .new_rules(&account.person_id, &body.session_id, &work)
            .await
    };
    let text = match tokio::time::timeout(new_rules_deadline(), recall).await {
        Ok(result) => result?,
        Err(_) => String::new(),
    };
    Ok(Json(json!({"text": text})))
}

/// `new_rules` for clients that acknowledge what they printed: the cards are reserved, and count
/// as shown only through `acknowledge_rule_cards`. Past the deadline nothing is reserved.
pub async fn rule_cards(
    State(state): State<AppState>,
    DeviceCaller { account, device_id }: DeviceCaller,
    Json(body): Json<NewRules>,
) -> ApiResult<RuleCards> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.context.chat.as_ref())?;
    if state.v2.is_some() {
        return Ok(Json(RuleCards::default()));
    }
    let offer = state.store.rule_cards(
        &account.person_id,
        &device_id,
        &body.session_id,
        &body.context,
    );
    let cards = match tokio::time::timeout(new_rules_deadline(), offer).await {
        Ok(result) => result?,
        Err(_) => RuleCards::default(),
    };
    Ok(Json(cards))
}

/// Receipts one request can carry. One update holds two; a client can have several waiting.
const MAX_RECEIPTS: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledge {
    session_id: String,
    context: WorkContext,
    receipts: Vec<String>,
}

#[derive(Serialize)]
pub struct Acknowledged {
    receipts: Vec<Receipt>,
}

pub async fn acknowledge_rule_cards(
    State(state): State<AppState>,
    DeviceCaller { account, device_id }: DeviceCaller,
    Json(body): Json<Acknowledge>,
) -> ApiResult<Acknowledged> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.context.chat.as_ref())?;
    if !(1..=MAX_RECEIPTS).contains(&body.receipts.len())
        || body
            .receipts
            .iter()
            .any(|id| id.len() > 128 || id.contains('\0'))
    {
        return Err(ApiError::invalid("receipts must be 1 to 20 receipt IDs"));
    }
    let receipts = state
        .store
        .acknowledge_rule_cards(
            &account.person_id,
            &device_id,
            &body.session_id,
            &body.context,
            &body.receipts,
        )
        .await?;
    Ok(Json(Acknowledged { receipts }))
}

/// Notes matching a file, its module or a touched symbol. Never counted as a fetch.
pub async fn topic(
    State(state): State<AppState>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<Topic>,
) -> Result<Json<Value>, ApiError> {
    let account = &caller.account;
    if body.path.trim().is_empty() {
        return Err(ApiError::invalid("path must not be empty"));
    }
    let context =
        chat_project(&state, &account.person_id, body.context.unwrap_or_default()).await?;
    let session = push_session_id(body.session_id.as_deref())?;
    if let Some(old) = OldAsker::of(&state, &caller, session, &context).await? {
        let text = old.file(&body.path, TOPIC_MAX_BYTES).await?;
        return Ok(Json(match text.is_empty() {
            true => json!({"notes": []}),
            false => json!({"notes": [], "card": text}),
        }));
    }
    let topic = state
        .store
        .topic_in(
            &account.person_id,
            &body.path,
            &context,
            push_session_id(body.session_id.as_deref())?,
            hook_agent(&headers).as_deref(),
        )
        .await?;
    let reply = json!(topic);
    record(
        &state,
        &account.person_id,
        Lookup::Topic,
        &reply,
        !topic.notes.is_empty() || topic.card.is_some(),
    )
    .await;
    Ok(Json(reply))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRecall {
    session_id: String,
    ordered: Option<OrderedIntent>,
    project_id: Option<String>,
    command: String,
    error_tail: Option<String>,
    chat: Option<ChatContext>,
    /// Original command, redacted and whitespace-normalized, before entity truncation.
    #[serde(default)]
    command_fact: Option<String>,
}

pub async fn command_recall(
    State(state): State<AppState>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<CommandRecall>,
) -> ApiResult<Value> {
    let account = &caller.account;
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.chat.as_ref())?;
    if body.command.len() > COMMAND_RECALL_MAX_BYTES
        || body
            .command_fact
            .as_ref()
            .is_some_and(|fact| fact.len() > COMMAND_RECALL_MAX_BYTES)
        || body
            .error_tail
            .as_ref()
            .is_some_and(|tail| tail.len() > ERROR_TAIL_MAX_BYTES)
    {
        return Err(ApiError::invalid(
            "command recall input exceeds its byte limit",
        ));
    }
    let work = chat_project(
        &state,
        &account.person_id,
        WorkContext {
            project_id: body.project_id,
            chat: body.chat,
            ..WorkContext::default()
        },
    )
    .await?;
    let observation = observe_ordered_run(
        &state,
        &caller,
        &headers,
        &body.session_id,
        &work,
        body.ordered.as_ref(),
        None,
    )
    .await?;
    let facts = RecallFacts {
        command: body.command_fact.clone(),
        agent: hook_agent(&headers),
        ..RecallFacts::default()
    };
    let old = OldAsker::of(&state, &caller, Some(&body.session_id), &work).await?;
    let recall = async {
        if let Some(old) = &old {
            let line = body.command_fact.as_deref().unwrap_or(&body.command);
            let output = body.error_tail.as_deref();
            return old.command(&state, line, output, TOPIC_MAX_BYTES).await;
        }
        let text = state
            .store
            .command_recall_in(
                &account.person_id,
                &body.session_id,
                work.project_id.as_deref(),
                &body.command,
                body.error_tail.as_deref(),
                work.chat.as_ref(),
                &facts,
            )
            .await?;
        Ok(text)
    };
    let text = match tokio::time::timeout(recall_deadline(), recall).await {
        Ok(result) => result?,
        Err(_) => String::new(),
    };
    let mut reply = json!({"text": text});
    if let Some(observation) = observation {
        reply["run_observation"] = observation;
    }
    Ok(Json(reply))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptRecall {
    session_id: String,
    ordered: Option<OrderedIntent>,
    prompt: String,
    #[serde(default)]
    context: WorkContext,
}

pub async fn prompt_recall(
    State(state): State<AppState>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<PromptRecall>,
) -> ApiResult<Value> {
    let account = &caller.account;
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.context.chat.as_ref())?;
    let observation = observe_ordered_run(
        &state,
        &caller,
        &headers,
        &body.session_id,
        &body.context,
        body.ordered.as_ref(),
        None,
    )
    .await?;
    let response = |text: String, spent: Option<bool>| {
        let mut reply = json!({"text": text});
        if let Some(spent) = spent {
            reply["budget_spent"] = json!(spent);
        }
        if let Some(observation) = &observation {
            reply["run_observation"] = observation.clone();
        }
        Ok(Json(reply))
    };
    if body.prompt.len() > PROMPT_QUERY_MAX_BYTES || body.prompt.contains('\0') {
        return response(String::new(), None);
    }
    let prompt = redact_sensitive_content(&body.prompt);
    if !should_recall(&prompt) {
        return response(String::new(), None);
    }
    let context = chat_project(&state, &account.person_id, body.context).await?;
    let old = OldAsker::of(&state, &caller, Some(&body.session_id), &context).await?;
    let recall = async {
        if let Some(old) = &old {
            let most = prompt_max_bytes(&headers);
            return Ok((old.message(&state, &prompt, most).await?, false));
        }
        if state
            .store
            .push_budget_spent(&account.person_id, &body.session_id)
            .await?
        {
            return Ok::<_, ApiError>((String::new(), true));
        }
        let (embedding, sentences) = prompt_vectors(&state, &prompt).await;
        Ok(state
            .store
            .prompt_recall_with_semantics(
                &account.person_id,
                &body.session_id,
                context,
                &prompt,
                embedding.as_deref(),
                &sentences,
                hook_agent(&headers).as_deref(),
                prompt_max_bytes(&headers),
                async |titles| {
                    let model = state.embeddings.as_ref()?;
                    let texts: Vec<_> = titles.iter().map(|(title, _)| *title).collect();
                    let embedded = model.queries(&texts).await?;
                    Some(
                        embedded
                            .iter()
                            .zip(titles)
                            .map(|(title, (_, query))| {
                                title.iter().zip(*query).map(|(a, b)| a * b).sum::<f32>()
                                    >= PARAPHRASE_TITLE_COSINE_MIN
                            })
                            .collect(),
                    )
                },
            )
            .await?)
    };
    let (text, spent) = match tokio::time::timeout(recall_deadline(), recall).await {
        Ok(result) => result?,
        Err(_) => (String::new(), false),
    };
    response(text, Some(spent))
}

pub async fn graph(
    State(state): State<AppState>,
    caller: Caller,
    Query(query): Query<GraphQuery>,
) -> ApiResult<Graph> {
    let filter = GraphFilter {
        scope: query.scope,
        project_id: query.project_id.filter(|id| !id.is_empty()),
        relation: query.relation,
    };
    Ok(Json(
        state
            .store
            .graph(
                &caller.account.person_id,
                &filter,
                query.cap,
                caller.device_id.is_some(),
            )
            .await?,
    ))
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn the_test_override_moves_the_recall_deadline_in_a_debug_build_only() {
        let moved = deadline_from(RECALL_TIMEOUT, Some("30000".into()));
        assert_eq!(
            moved,
            if cfg!(debug_assertions) {
                std::time::Duration::from_secs(30)
            } else {
                RECALL_TIMEOUT
            }
        );
        assert_eq!(
            deadline_from(RECALL_TIMEOUT, Some("soon".into())),
            RECALL_TIMEOUT
        );
        assert_eq!(deadline_from(RECALL_TIMEOUT, None), RECALL_TIMEOUT);
        // The client's new-rules timeout is 1 s: this route stops well before it.
        assert!(NEW_RULES_TIMEOUT <= std::time::Duration::from_millis(500));
    }
}
