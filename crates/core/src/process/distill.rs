mod fit;

pub use fit::fit_fields;

use super::entities::normalize_command;
use crate::capture::{CaptureKind, Observation, WorkContext, redact_sensitive_content};
use crate::id::sha256_hex;
use crate::memory::validate::validate_quality;
use crate::memory::validate::{
    DETAIL_MAX, FIELD_TEXT_MAX, LIST_ITEM_MAX, LIST_MAX_ITEMS, SUMMARY_SUGGESTED, TITLE_SUGGESTED,
};
use crate::memory::{Fields, Kind, SaveInput, Scope};
use serde_json::{Map, Value, json};

const MAX_TYPED_NOTES: usize = 64;
const MAX_GOTCHAS: usize = 3;
pub const HANDOFF_FILES_MAX: usize = 20;
/// Characters of the task line and of the last command in the handoff summary.
const TASK_MAX: usize = 100;
const RUN_MAX: usize = 60;
/// The next-step part, including its `Next:` or `Last request:` label.
const NEXT_SUMMARY_MAX: usize = 90;
/// Normalised commands starting with one of these are "the test command" (D3).
const TEST_COMMANDS: [&str; 13] = [
    "cargo test",
    "cargo nextest",
    "npm test",
    "npm run test",
    "pnpm test",
    "yarn test",
    "bun test",
    "bunx vitest",
    "pytest",
    "python -m pytest",
    "go test",
    "make test",
    "just test",
];

/// One distilled note and the files it is about (its entity context).
#[derive(Clone, Debug)]
pub struct Note {
    pub input: SaveInput,
    pub files: Vec<String>,
}

/// Rule-based output of one session: typed notes from `Decision:`-style lines, a fail-then-fix
/// gotcha, a test-command fact, and a handoff. All are plain `SaveInput`s built to pass the same
/// validation and quality rules as an agent's save. Session digests are not written.
#[derive(Clone, Debug, Default)]
pub struct Distilled {
    pub notes: Vec<Note>,
    pub handoff: Option<SaveInput>,
    pub why_none: Vec<&'static str>,
}

/// One handoff per (owner, project-or-repository, branch, worktree): the id is derived, so a
/// later distill in the same checkout replaces it.
pub fn handoff_id(person_id: &str, ctx: &WorkContext) -> String {
    let place = ctx
        .project_id
        .as_deref()
        .or(ctx.repository.as_deref())
        .unwrap_or("");
    let parts = [
        person_id,
        place,
        ctx.branch.as_deref().unwrap_or(""),
        ctx.worktree.as_deref().unwrap_or(""),
    ];
    format!("hnd_{}", &sha256_hex(&parts)[..32])
}

pub fn distill(observations: &[Observation]) -> Distilled {
    let text: Vec<&Observation> = observations
        .iter()
        .filter(|o| matches!(o.kind, CaptureKind::Prompt | CaptureKind::Assistant))
        .collect();
    let mut notes: Vec<Note> = typed_notes(&text)
        .into_iter()
        .map(|(input, files)| Note { input, files })
        .collect();
    let failures = failures(observations);
    notes.extend(gotchas(observations, &failures));
    notes.extend(test_fact(observations));
    // System saves skip the agent quality check, so what would fail it is not worth keeping.
    notes.retain(|n| passes_quality(&n.input));
    for note in &mut notes {
        fit::fit(&mut note.input);
    }
    let why_none = if notes.is_empty() {
        let mut reasons = Vec::new();
        if !observations.iter().any(|o| o.kind == CaptureKind::Edit) {
            reasons.push("no_edits");
        }
        if !text.iter().any(|o| has_typed_line(&o.content)) {
            reasons.push("no_typed_lines");
        }
        if !observations
            .iter()
            .any(|o| o.kind == CaptureKind::Command && is_test_command(command_text(o)))
        {
            reasons.push("no_test_runs");
        }
        if gotchas(observations, &failures).is_empty() {
            reasons.push("no_fixed_failures");
        }
        if observations
            .iter()
            .any(|o| o.context.origin.as_deref() == Some("automation"))
        {
            reasons.push("automated");
        }
        reasons
    } else {
        Vec::new()
    };
    Distilled {
        notes,
        handoff: stored_handoff(observations, &failures, HandoffFormat::Display),
        why_none,
    }
}

/// The 0.1.19 input for exact handoff deduplication across upgrades.
pub fn legacy_handoff(observations: &[Observation]) -> Option<SaveInput> {
    stored_handoff(
        observations,
        &failures(observations),
        HandoffFormat::Identity,
    )
}

/// The handoff as it is saved: cut to the size of a save when a long session made it too big.
/// `handoff` considers the first 20 entries of each list, so only those are reordered and cut here.
/// The summary counts the files and open items listed before this cut, at most 20 of each.
fn stored_handoff(
    observations: &[Observation],
    failures: &[Failure<'_>],
    format: HandoffFormat,
) -> Option<SaveInput> {
    let mut input = handoff(observations, failures, format)?;
    if !fit::fits(&input) {
        most_useful_first(&mut input, observations, failures);
        fit::fit(&mut input);
    }
    Some(input)
}

/// Puts what the next session needs most at the front of each list, where a cut keeps it: what
/// still fails, the newest lines from prompts, and the last edited files. The agent's own lines
/// keep the order it wrote them in.
fn most_useful_first(
    input: &mut SaveInput,
    observations: &[Observation],
    failures: &[Failure<'_>],
) {
    let Some(Value::Object(fields)) = &mut input.fields else {
        return;
    };
    let (agent_next, agent_open, ..) = agent_lines(observations);
    if agent_next.is_empty()
        && let Some(Value::Array(steps)) = fields.get_mut("next_steps")
        && steps.len() > 1
    {
        // Prompt lines are oldest first. The first stays: the summary names it.
        steps[1..].reverse();
    }
    if let Some(Value::Array(open)) = fields.get_mut("open_questions") {
        if agent_open.is_empty() {
            open.reverse();
        }
        let failing: Vec<Value> = still_failing(observations, failures)
            .into_iter()
            .map(|(line, _)| Value::String(clip(&line, LIST_ITEM_MAX)))
            .collect();
        open.sort_by_key(|item| !failing.contains(item));
    }
    if let Some(Value::Array(files)) = fields.get_mut("files") {
        files.sort_by_cached_key(|file| {
            std::cmp::Reverse(observations.iter().rposition(|o| {
                o.kind == CaptureKind::Edit
                    && o.context
                        .files
                        .iter()
                        .any(|f| file.as_str() == Some(clip(f, LIST_ITEM_MAX).as_str()))
            }))
        });
    }
}

/// One line per command that failed and never passed later, with the event of its failure.
fn still_failing<'a>(
    observations: &[Observation],
    failures: &[Failure<'a>],
) -> Vec<(String, &'a str)> {
    let mut lines = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for failure in failures {
        let later_pass = observations[failure.index + 1..].iter().any(|o| {
            o.kind == CaptureKind::Command && o.ok == Some(true) && key_of(o) == failure.key
        });
        if later_pass || seen.contains(&failure.key.as_str()) {
            continue;
        }
        seen.push(&failure.key);
        let error = error_line(failure.observation).unwrap_or_default();
        lines.push((
            format!("`{}` still failing: {error}", failure.key),
            failure.observation.event_id.as_str(),
        ));
    }
    lines
}

fn passes_quality(input: &SaveInput) -> bool {
    Fields::parse(input.kind, input.fields.clone())
        .is_ok_and(|fields| validate_quality(input, &fields).is_ok())
}

/// One failed command and what followed it.
struct Failure<'a> {
    key: String,
    observation: &'a Observation,
    index: usize,
}

fn command_text(o: &Observation) -> &str {
    o.context
        .commands
        .first()
        .map(String::as_str)
        .or_else(|| o.content.lines().next())
        .unwrap_or("")
}

/// The first two words of the normalised command: `cargo test` for `cargo test --workspace`.
fn key_of(o: &Observation) -> String {
    normalize_command(command_text(o))
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The text after `exit <n>: ` (or `failed: `) on the second line of a failed command capture.
fn error_line(o: &Observation) -> Option<String> {
    let line = o.content.lines().nth(1)?;
    let (head, rest) = line.split_once(": ")?;
    (head.starts_with("exit ") || head == "failed").then(|| rest.trim().to_owned())
}

fn failures(observations: &[Observation]) -> Vec<Failure<'_>> {
    observations
        .iter()
        .enumerate()
        .filter(|(_, o)| o.kind == CaptureKind::Command && o.ok == Some(false))
        .map(|(index, o)| Failure {
            key: key_of(o),
            observation: o,
            index,
        })
        .filter(|f| !f.key.is_empty())
        .collect()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// D2: for each failed key, the first later passing command with an edit between them.
fn gotchas(observations: &[Observation], failures: &[Failure<'_>]) -> Vec<Note> {
    let mut seen: Vec<&str> = Vec::new();
    let mut notes = Vec::new();
    for failure in failures {
        if notes.len() >= MAX_GOTCHAS || seen.contains(&failure.key.as_str()) {
            continue;
        }
        let Some(pass) = observations[failure.index + 1..].iter().position(|o| {
            o.kind == CaptureKind::Command && o.ok == Some(true) && key_of(o) == failure.key
        }) else {
            continue;
        };
        let pass = failure.index + 1 + pass;
        let edits: Vec<&Observation> = observations[failure.index + 1..pass]
            .iter()
            .filter(|o| o.kind == CaptureKind::Edit)
            .collect();
        if edits.is_empty() {
            continue;
        }
        seen.push(&failure.key);
        let mut files = Vec::new();
        let mut evidence = evidence_of(&failure.observation.event_id);
        for edit in &edits {
            for file in &edit.context.files {
                push_unique(&mut files, file);
            }
            push_evidence(&mut evidence, &edit.event_id);
        }
        push_evidence(&mut evidence, &observations[pass].event_id);
        let key = &failure.key;
        let names: Vec<&str> = files.iter().take(2).map(|f| basename(f)).collect();
        let error = error_line(failure.observation).filter(|e| e.chars().count() >= 20);
        let edited: Vec<&str> = files.iter().take(3).map(String::as_str).collect();
        let symptom = error_line(failure.observation)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| format!("`{key}` exited non-zero"));
        let fix = format!(
            "Edited {}",
            files
                .iter()
                .take(5)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let summary_source = error.unwrap_or_else(|| {
            format!(
                "`{key}` failed, then passed after editing {}.",
                edited.join(", ")
            )
        });
        let summary = clip(&summary_source, SUMMARY_SUGGESTED);
        let detail = kept_detail(&summary_source, &summary);
        notes.push(Note {
            input: SaveInput {
                kind: Kind::Gotcha,
                title: clip(
                    &format!("`{key}` failed until {} changed", names.join(", ")),
                    TITLE_SUGGESTED,
                ),
                summary,
                reason:
                    "Seen in one session: the command failed, files were edited, then it passed."
                        .to_owned(),
                detail,
                fields: Some(json!({
                    "symptom": clip(&symptom, FIELD_TEXT_MAX),
                    "fix": clip(&fix, FIELD_TEXT_MAX),
                })),
                evidence,
                supersedes: None,
                contradicts: None,
                scope: None,
                aliases: Vec::new(),
                applies_when: Default::default(),
                hold: false,
            },
            files,
        });
    }
    notes
}

/// Whether a shell command is a recognised test command (D3).
pub fn is_test_command(command: &str) -> bool {
    let command = normalize_command(command);
    TEST_COMMANDS
        .iter()
        .any(|t| command == *t || command.strip_prefix(t).is_some_and(|r| r.starts_with(' ')))
}

/// Whether a text has a `Decision:`-style line (any typed label with a value), the lines the
/// distiller turns into notes.
pub fn has_typed_line(text: &str) -> bool {
    text.lines().any(|line| {
        line.trim().split_once(':').is_some_and(|(label, value)| {
            typed_kind(&label.trim().to_ascii_lowercase()).is_some() && !value.trim().is_empty()
        })
    })
}

const STRONG_PREFIXES: &[&str] = &[
    "no,",
    "wrong",
    "that's wrong",
    "i told you",
    "i said",
    "stop doing",
    "jangan",
    "bukan begitu",
    "salah",
    "sudah saya bilang",
];

const DIRECTIVE_PREFIXES: &[&str] = &[
    "don't ",
    "dont ",
    "never ",
    "always ",
    "stop ",
    "please don't ",
    "please never ",
    "please always ",
];

const ORDINARY_PHRASES: &[&str] = &[
    "no problem",
    "no worries",
    "no, thanks",
    "no, thank you",
    "no, no problem",
    "don't worry",
    "dont worry",
    "never mind",
    "nevermind",
    "stop here",
    "jangan khawatir",
    "salah satu",
];

/// Checks a single line as a possible correction in an ongoing conversation.
pub fn is_correction(line: &str) -> bool {
    first_correction(line, &[], true).is_some()
}

fn strip_list_marker(line: &str) -> &str {
    if let Some(line) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return line;
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(line) = line[digits..].strip_prefix(". ")
    {
        return line;
    }
    line
}

fn prefix_matches(lower: &str, prefix: &str) -> bool {
    lower.strip_prefix(prefix).is_some_and(|rest| {
        prefix.ends_with([',', ' ']) || !rest.starts_with(char::is_alphanumeric)
    })
}

fn strong_correction(lower: &str) -> bool {
    STRONG_PREFIXES
        .iter()
        .any(|prefix| prefix_matches(lower, prefix))
}

fn refers_back(lower: &str) -> bool {
    lower.starts_with("again,")
        || ((lower.starts_with("do not ") || lower.starts_with("you "))
            && lower
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word == "again"))
}

/// The first correction line in a prompt. Fenced code, boilerplate, a closed `<pasted>` block,
/// and a pasted Cairn brief are skipped. A known title is skipped wherever it stands, and
/// scanning continues. `known_titles` are already normalised. The initial task is never scanned.
pub fn first_correction(text: &str, known_titles: &[String], ongoing: bool) -> Option<String> {
    if !ongoing {
        return None;
    }
    let raw: Vec<&str> = text.lines().collect();
    let lines: Vec<String> = raw.iter().copied().map(normalize_line).collect();
    let mut index = 0;
    let mut fenced = false;
    let mut eligible = Vec::new();
    while index < lines.len() {
        let line = &lines[index];
        if is_fence(line) {
            if !fenced
                && is_json_fence(line)
                && let Some(next) = pasted_brief_end(&raw, &lines, index, known_titles)
            {
                index = next;
                continue;
            }
            fenced = !fenced;
            index += 1;
            continue;
        }
        if fenced {
            index += 1;
            continue;
        }
        if line == "<pasted>"
            && let Some(close) = lines[index + 1..]
                .iter()
                .position(|line| line == "</pasted>")
        {
            index += close + 2;
            continue;
        }
        if line.is_empty() || is_boilerplate(line) || is_known_title(line, known_titles) {
            index += 1;
            continue;
        }
        let line = strip_list_marker(line);
        if !is_known_title(line, known_titles) {
            let lower = line.to_ascii_lowercase();
            if !ORDINARY_PHRASES
                .iter()
                .any(|phrase| prefix_matches(&lower, phrase))
            {
                eligible.push((line, lower));
            }
        }
        index += 1;
    }
    let sign = eligible
        .iter()
        .any(|(_, lower)| strong_correction(lower) || refers_back(lower));
    eligible.into_iter().find_map(|(line, lower)| {
        (strong_correction(&lower)
            || (sign && lower.starts_with("do not "))
            || DIRECTIVE_PREFIXES
                .iter()
                .any(|prefix| prefix_matches(&lower, prefix)))
        .then(|| line.to_owned())
    })
}

fn normalize_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_fence(line: &str) -> bool {
    line.starts_with("```") || line.starts_with("~~~")
}

fn is_json_fence(line: &str) -> bool {
    line.eq_ignore_ascii_case("```json") || line.eq_ignore_ascii_case("~~~json")
}

fn is_known_title(line: &str, known_titles: &[String]) -> bool {
    if line.is_empty() {
        return false;
    }
    let key = line.to_ascii_lowercase();
    known_titles.iter().any(|title| title == &key)
}

/// The overflow line `hook/inject.rs` appends after a rendered brief.
const OVERFLOW_TAIL: &str =
    " more rules and preferences (memory_search kind=rule or kind=preference)";

fn is_overflow_line(line: &str) -> bool {
    let Some(count) = line.strip_suffix(OVERFLOW_TAIL) else {
        return false;
    };
    !count.is_empty()
        && count.bytes().all(|byte| byte.is_ascii_digit())
        && !(count.len() > 1 && count.starts_with('0'))
}

/// When the fence is a Cairn brief, the index of the first line after it that is neither a
/// known title nor the overflow line. That line is scanned again.
fn pasted_brief_end(
    raw: &[&str],
    lines: &[String],
    start: usize,
    known_titles: &[String],
) -> Option<usize> {
    let close = (start + 1..lines.len()).find(|&index| is_fence(&lines[index]))?;
    let body = raw[start + 1..close].join("\n");
    let value: Value = serde_json::from_str(&body).ok()?;
    let obj = value.as_object()?;
    if !obj.get("L0 Identity").is_some_and(Value::is_array)
        || !obj.get("L1 Essential").is_some_and(Value::is_array)
    {
        return None;
    }
    let mut next = close + 1;
    while next < lines.len()
        && (is_known_title(&lines[next], known_titles) || is_overflow_line(&lines[next]))
    {
        next += 1;
    }
    Some(next)
}

/// D3: the first passing test command of the session.
fn test_fact(observations: &[Observation]) -> Option<Note> {
    let passed = observations.iter().find(|o| {
        o.kind == CaptureKind::Command && o.ok == Some(true) && is_test_command(command_text(o))
    })?;
    let command = normalize_command(command_text(passed));
    let summary_source = format!("`{command}` is the test command that passed in this repository.");
    let summary = clip(&summary_source, SUMMARY_SUGGESTED);
    let detail = kept_detail(&summary_source, &summary);
    Some(Note {
        input: SaveInput {
            kind: Kind::Fact,
            title: clip(
                &format!("Tests run with `{}`", clip(&command, 50)),
                TITLE_SUGGESTED,
            ),
            summary,
            reason: "Observed a passing run in a session.".to_owned(),
            detail,
            fields: Some(json!({ "source": "session capture" })),
            evidence: evidence_of(&passed.event_id),
            supersedes: None,
            contradicts: None,
            scope: None,
            aliases: Vec::new(),
            applies_when: Default::default(),
            hold: false,
        },
        files: Vec::new(),
    })
}

fn kept_detail(source: &str, summary: &str) -> Option<String> {
    if source.chars().count() <= summary.chars().count() {
        None
    } else {
        Some(clip(source, DETAIL_MAX))
    }
}

/// D4: what the next session needs: the task, edited files, the last run, next steps and open
/// items. The agent's own `Next:`/`Open:` lines win over the ones derived from prompts.
#[derive(Clone, Copy)]
enum HandoffFormat {
    Display,
    Identity,
}

impl HandoffFormat {
    fn clip(self, text: &str, max_chars: usize) -> String {
        match self {
            Self::Display => clip_at_word(text, max_chars),
            Self::Identity => clip(text, max_chars),
        }
    }

    fn ends_with_stop(self, text: &str) -> bool {
        match self {
            Self::Display => ends_with_stop(text),
            Self::Identity => text.ends_with(['.', '!', '?']),
        }
    }
}

fn handoff(
    observations: &[Observation],
    failures: &[Failure<'_>],
    format: HandoffFormat,
) -> Option<SaveInput> {
    let mut next_steps = Vec::new();
    let mut open = Vec::new();
    let mut files = Vec::new();
    let mut evidence = Vec::new();
    let mut task: Option<String> = None;
    let mut last_request: Option<String> = None;
    for observation in observations {
        if observation.kind == CaptureKind::Edit {
            for file in &observation.context.files {
                if files.len() < HANDOFF_FILES_MAX {
                    push_unique(&mut files, file);
                }
            }
        }
        if observation.kind != CaptureKind::Prompt {
            continue;
        }
        let mut fenced = false;
        let mut request = None;
        for line in observation.content.lines() {
            let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if line.starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
            // A dead end is its own list. It is not a request, a next step or an open question.
            if agent_label(&line) == Some(AgentLabel::DeadEnd) {
                continue;
            }
            // A request may name a command with its --flags; only the markers skip such lines.
            if request.is_none() && !is_next_step(&line) && is_request(&line) {
                let line = line.trim_end_matches(['.', ':', ' ']);
                request = Some(match format {
                    HandoffFormat::Display => line.to_owned(),
                    HandoffFormat::Identity => clip(line, TASK_MAX),
                });
            }
            if is_boilerplate(&line) {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let mut used = false;
            if is_next_step(&line) {
                used |= push_unique(&mut next_steps, &line);
            }
            if has_marker(
                &lower,
                &[
                    "todo",
                    "unresolved",
                    "blocked",
                    "not yet",
                    "not covered",
                    "untested",
                    "follow up",
                    "follow-up",
                    "remaining",
                ],
            ) {
                used |= push_unique(&mut open, &line);
            }
            if used {
                push_evidence(&mut evidence, &observation.event_id);
            }
        }
        if let Some(request) = request {
            task.get_or_insert_with(|| request.clone());
            last_request = Some(request);
        }
    }
    let (agent_next, agent_open, agent_dead, agent_event) = agent_lines(observations);
    if !agent_open.is_empty() {
        open = agent_open;
    }
    for (line, event) in still_failing(observations, failures) {
        push_evidence(&mut evidence, event);
        push_unique(&mut open, &line);
    }
    let last = observations.last()?;
    let edited = observations.iter().any(|o| o.kind == CaptureKind::Edit);
    if !agent_next.is_empty() {
        next_steps = agent_next;
    }
    if !edited && next_steps.is_empty() && open.is_empty() {
        return None;
    }
    if let Some(event) = agent_event {
        push_evidence(&mut evidence, &event);
    }
    if next_steps.is_empty()
        && let Some(request) = last_request.filter(|request| Some(request) != task.as_ref())
    {
        push_unique(
            &mut next_steps,
            &format!("Last request: {}", format.clip(&request, TASK_MAX)),
        );
    }
    let outside = observations
        .iter()
        .filter(|observation| observation.kind == CaptureKind::Edit)
        .map(|observation| observation.context.outside_files)
        .max()
        .unwrap_or(0);
    let last_run = observations
        .iter()
        .rev()
        .find(|o| o.kind == CaptureKind::Command && o.ok.is_some())
        .map(|o| {
            let command = clip(&normalize_command(command_text(o)), RUN_MAX);
            let result = if o.ok == Some(true) {
                "passed"
            } else {
                "failed"
            };
            format!("Last run: `{command}` {result}")
        });
    let place = last
        .context
        .branch
        .clone()
        .or_else(|| {
            last.context
                .repository
                .as_deref()
                .map(|r| basename(r.strip_prefix("local:").unwrap_or(r)).to_owned())
        })
        .unwrap_or_else(|| "workspace".to_owned());
    let summary_parts = handoff_parts(
        (task.as_deref(), next_steps.first().map(String::as_str)),
        files.len(),
        outside,
        last_run.as_deref(),
        open.len(),
        &date(last.captured_at),
        format,
    );
    let summary_source = join_summary(&summary_parts, format);
    let summary = fit_summary(&summary_parts, SUMMARY_SUGGESTED, format);
    let mut detail = kept_detail(&summary_source, &summary);
    if !agent_dead.is_empty() {
        let block = agent_dead.join("\n");
        detail = Some(match detail.filter(|text| !text.is_empty()) {
            Some(existing) => format!("{existing}\n{block}"),
            None => block,
        });
    }
    let mut fields = json!({ "next_steps": next_steps, "open_questions": open, "files": files });
    if !agent_dead.is_empty() {
        fields["dead_ends"] = json!(agent_dead);
    }
    Some(SaveInput {
        kind: Kind::Handoff,
        title: clip(&format!("Handoff: {place}"), TITLE_SUGGESTED),
        summary,
        reason: "Derived from the captures of one session.".to_owned(),
        detail,
        fields: Some(fields),
        evidence,
        supersedes: None,
        contradicts: None,
        scope: Some(Scope::Personal),
        aliases: Vec::new(),
        applies_when: Default::default(),
        hold: false,
    })
}

/// The `Next:`, `Open:` and `Dead end:` lines of the latest assistant capture that has any.
fn agent_lines(
    observations: &[Observation],
) -> (Vec<String>, Vec<String>, Vec<String>, Option<String>) {
    for observation in observations.iter().rev() {
        if observation.kind != CaptureKind::Assistant {
            continue;
        }
        let (mut next, mut open, mut dead) = (Vec::new(), Vec::new(), Vec::new());
        for line in observation.content.lines() {
            let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
            match agent_label(&line) {
                Some(AgentLabel::Next) => {
                    push_unique(&mut next, &line);
                }
                Some(AgentLabel::Open) => {
                    push_unique(&mut open, &line);
                }
                Some(AgentLabel::DeadEnd) => {
                    push_unique(&mut dead, &line);
                }
                None => {}
            }
        }
        if !next.is_empty() || !open.is_empty() || !dead.is_empty() {
            return (next, open, dead, Some(observation.event_id.clone()));
        }
    }
    (Vec::new(), Vec::new(), Vec::new(), None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentLabel {
    Next,
    Open,
    DeadEnd,
}

/// `Next: ...`, `Open: ...` or `Dead end: ...` with text after it, after an optional `- ` or `* `.
pub fn agent_label(line: &str) -> Option<AgentLabel> {
    let line = line.trim();
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    let (label, rest) = line.split_once(':')?;
    if rest.trim().is_empty() {
        return None;
    }
    match label.trim().to_ascii_lowercase().as_str() {
        "next" => Some(AgentLabel::Next),
        "open" => Some(AgentLabel::Open),
        "dead end" => Some(AgentLabel::DeadEnd),
        _ => None,
    }
}

/// A prompt line that says what to do: three or more words, not a tag such as `<system-reminder>`
/// and not a labelled line such as `Decision: ...`, whose note is saved on its own.
fn is_request(line: &str) -> bool {
    let mut words = line.split_whitespace();
    !line.starts_with(['<', '#', '$', '>'])
        && !words.next().is_some_and(|first| first.ends_with(':'))
        && words.count() >= 2
}

/// `YYYY-MM-DD` (UTC) of an epoch second, by the civil-from-days algorithm.
pub(crate) fn date(seconds: i64) -> String {
    let z = seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn typed_notes(observations: &[&Observation]) -> Vec<(SaveInput, Vec<String>)> {
    let mut notes: Vec<Draft> = Vec::new();
    'sources: for observation in observations {
        let mut current: Option<Draft> = None;
        for line in observation.content.lines() {
            let Some((label, value)) = line.trim().split_once(':') else {
                notes.extend(current.take());
                continue;
            };
            let label = label.trim().to_ascii_lowercase();
            let value = value.trim();
            if let Some(kind) = typed_kind(&label) {
                notes.extend(current.take());
                if notes.len() >= MAX_TYPED_NOTES {
                    break 'sources;
                }
                if !value.is_empty() {
                    current = Some(Draft::new(kind, value, observation));
                }
            } else if let Some(draft) = current.as_mut()
                && draft.take_field(&label, value)
            {
                // Metadata must immediately follow its typed note; prose ends it.
            } else {
                notes.extend(current.take());
            }
        }
        notes.extend(current);
        if notes.len() >= MAX_TYPED_NOTES {
            break;
        }
    }
    notes.into_iter().map(Draft::into_note).collect()
}

fn typed_kind(label: &str) -> Option<Kind> {
    match label {
        "decision" => Some(Kind::Decision),
        "gotcha" => Some(Kind::Gotcha),
        "procedure" => Some(Kind::Procedure),
        "rule" => Some(Kind::Rule),
        "fact" => Some(Kind::Fact),
        _ => None,
    }
}

struct Draft {
    kind: Kind,
    value: String,
    reason: String,
    fields: Map<String, Value>,
    event_id: String,
    files: Vec<String>,
}

impl Draft {
    fn new(kind: Kind, value: &str, observation: &Observation) -> Self {
        Self {
            kind,
            value: value.to_owned(),
            reason: String::new(),
            fields: Map::new(),
            event_id: observation.event_id.clone(),
            files: observation.context.files.clone(),
        }
    }

    /// Maps a metadata label to this kind's field. False when the label does not belong.
    fn take_field(&mut self, label: &str, value: &str) -> bool {
        if value.is_empty() {
            return false;
        }
        let key = match (self.kind, label) {
            (_, "reason") => {
                self.reason = value.to_owned();
                return true;
            }
            (Kind::Decision, "decision context") => "context",
            (Kind::Decision, "consequences") => "consequences",
            (Kind::Decision, "alternative" | "alternatives") => {
                return self.push("alternatives", value);
            }
            (Kind::Rule, "exceptions") => "exceptions",
            (Kind::Gotcha, "symptom") => "symptom",
            (Kind::Gotcha, "cause") => "cause",
            (Kind::Gotcha, "fix") => "fix",
            (Kind::Procedure, "step") => return self.push("steps", value),
            (Kind::Procedure, "when") => "when",
            (Kind::Fact, "source") => "source",
            _ => return false,
        };
        self.fields
            .insert(key.to_owned(), Value::String(value.to_owned()));
        true
    }

    fn push(&mut self, key: &str, value: &str) -> bool {
        let list = self.fields.entry(key).or_insert_with(|| json!([]));
        if let Value::Array(items) = list
            && items.len() < LIST_MAX_ITEMS
        {
            items.push(Value::String(clip(value, LIST_ITEM_MAX)));
        }
        true
    }

    fn into_note(self) -> (SaveInput, Vec<String>) {
        let summary_source = format!("{} noted in a session: {}", self.kind.as_str(), self.value);
        let summary = clip(&summary_source, SUMMARY_SUGGESTED);
        let detail = kept_detail(&summary_source, &summary);
        let input = SaveInput {
            kind: self.kind,
            title: clip(&self.value, TITLE_SUGGESTED),
            // The summary may not repeat the title (quality rule), so it says where it came from.
            summary,
            // Provenance only; no cause is invented.
            reason: if self.reason.chars().count() < 10 {
                "Distilled from a captured session note.".to_owned()
            } else {
                self.reason
            },
            detail,
            fields: Some(Value::Object(self.fields)),
            evidence: evidence_of(&self.event_id),
            supersedes: None,
            contradicts: None,
            scope: None,
            aliases: Vec::new(),
            applies_when: Default::default(),
            hold: false,
        };
        (input, self.files)
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Cut `text` to `max_chars` at a word, with `\u{2026}`. Use a character boundary when a nearby
/// word boundary is missing.
fn clip_at_word(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let head: String = text.chars().take(max_chars - 1).collect();
    let at_word_end = text[head.len()..].starts_with(char::is_whitespace);
    let cut = match head.rfind(char::is_whitespace) {
        Some(at) if !at_word_end && head[..at].chars().count() > max_chars / 2 => &head[..at],
        _ => head.as_str(),
    };
    format!("{}\u{2026}", cut.trim_end())
}

/// A command, heading, quote or option line. A pasted brief (an agent preamble, a README) is full
/// of them, and their "blocked" or "should" is not the person's own open item.
fn is_boilerplate(line: &str) -> bool {
    line.starts_with(['#', '$', '>'])
        || line
            .split(' ')
            .any(|word| word.len() > 2 && word.starts_with("--"))
}

fn has_marker(lower: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| lower.contains(marker))
}

/// `next:` or `todo:` at the start of the line, after an optional `- ` or `* `.
fn is_next_step(line: &str) -> bool {
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    let lower = line.to_ascii_lowercase();
    lower.starts_with("next:") || lower.starts_with("todo:")
}

/// `Task: … Next: … N open items. Last run: `cmd` passed. N project files. Last activity: date.`
/// A missing part is left out. The parts are in priority order.
fn handoff_parts(
    (task, next_step): (Option<&str>, Option<&str>),
    files: usize,
    outside: u32,
    last_run: Option<&str>,
    open: usize,
    when: &str,
    format: HandoffFormat,
) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(task) = task.map(str::trim).filter(|task| !task.is_empty()) {
        parts.push(format!("Task: {}", format.clip(task, TASK_MAX)));
    }
    if let Some(step) = next_step.map(str::trim).filter(|step| !step.is_empty()) {
        parts.push(summary_next(step, format));
    }
    let items = if open == 1 { "item" } else { "items" };
    parts.push(format!("{open} open {items}"));
    if let Some(last_run) = last_run.map(str::trim).filter(|text| !text.is_empty()) {
        parts.push(last_run.to_owned());
    }
    if files > 0 {
        let noun = if files == 1 { "file" } else { "files" };
        let mut count = format!("{files} project {noun}");
        if outside > 0 {
            count.push_str(&format!(" ({outside} outside the project)"));
        }
        parts.push(count);
    }
    if !when.is_empty() {
        parts.push(format!("Last activity: {when}"));
    }
    parts
}

/// `Next:` or the existing `Last request:` label, at most 90 characters including the label.
fn summary_next(step: &str, format: HandoffFormat) -> String {
    let step = step
        .strip_prefix("- ")
        .or_else(|| step.strip_prefix("* "))
        .unwrap_or(step);
    let lower = step.to_ascii_lowercase();
    let labelled = if lower.starts_with("last request:") || lower.starts_with("next:") {
        step.to_owned()
    } else {
        format!("Next: {step}")
    };
    format.clip(&labelled, NEXT_SUMMARY_MAX)
}

/// A stop, or a stop followed by a closing quote or bracket: `done.)`, `"done."`.
fn ends_with_stop(text: &str) -> bool {
    text.trim_end_matches([')', ']', '}', '"', '\'', '\u{201d}', '\u{2019}', '\u{bb}'])
        .ends_with(['.', '!', '?', '\u{2026}'])
}

fn join_summary(parts: &[String], format: HandoffFormat) -> String {
    let mut joined = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            if format.ends_with_stop(&parts[index - 1]) {
                joined.push(' ');
            } else {
                joined.push_str(". ");
            }
        }
        joined.push_str(part);
    }
    if !joined.is_empty() && !format.ends_with_stop(&joined) {
        joined.push('.');
    }
    joined
}

/// The longest prefix of `parts` that fits in `max_chars`. Later parts are lower priority.
fn fit_summary(parts: &[String], max_chars: usize, format: HandoffFormat) -> String {
    let mut kept = Vec::new();
    for part in parts {
        kept.push(part.clone());
        if join_summary(&kept, format).chars().count() > max_chars {
            kept.pop();
            break;
        }
    }
    join_summary(&kept, format)
}

/// Bytes for the compact card, and for the label plus the card together.
pub const COMPACTION_CARD_MAX_BYTES: usize = 600;
/// Project paths listed on the card before `+N more`.
pub const COMPACTION_FILES_SHOWN: usize = 5;
/// First line of a brief fetched because the host compacted the chat.
pub const RESTORED_LABEL: &str = "Restored after compaction.";

/// This session's work, from the same handoff summary distill would save. Empty observations,
/// and observations that would not make a handoff, have no card.
pub fn compaction_card(observations: &[Observation]) -> Option<String> {
    if observations.is_empty() {
        return None;
    }
    let save = handoff(
        observations,
        &failures(observations),
        HandoffFormat::Display,
    )?;
    let files = card_files(&save);
    let text = fit_card(&save.summary, &files);
    (!text.is_empty()).then_some(text)
}

fn card_files(input: &SaveInput) -> Vec<String> {
    input
        .fields
        .as_ref()
        .and_then(|value| value.get("files"))
        .and_then(|value| value.as_array())
        .map(|files| {
            files
                .iter()
                .filter_map(|file| file.as_str().map(str::to_owned))
                .filter(|file| !file.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Summary, then `Files: a, b, +N more` with at most five paths. The whole card stays within
/// [`COMPACTION_CARD_MAX_BYTES`].
fn fit_card(summary: &str, files: &[String]) -> String {
    let summary = clip_bytes(summary, COMPACTION_CARD_MAX_BYTES);
    if files.is_empty() {
        return summary;
    }
    let mut shown = files.len().min(COMPACTION_FILES_SHOWN);
    loop {
        let line = files_line(files, shown);
        let card = if summary.is_empty() {
            line
        } else if line.is_empty() {
            summary.clone()
        } else {
            format!("{summary}\n{line}")
        };
        if card.len() <= COMPACTION_CARD_MAX_BYTES || shown == 0 {
            return if card.len() <= COMPACTION_CARD_MAX_BYTES {
                card
            } else {
                summary
            };
        }
        shown -= 1;
    }
}

fn files_line(files: &[String], shown: usize) -> String {
    let shown = shown.min(files.len()).min(COMPACTION_FILES_SHOWN);
    let names = files
        .iter()
        .take(shown)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if names.is_empty() {
        return String::new();
    }
    let rest = files.len().saturating_sub(shown);
    if rest > 0 {
        format!("Files: {names}, +{rest} more")
    } else {
        format!("Files: {names}")
    }
}

fn clip_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        text.to_owned()
    } else {
        text[..text.floor_char_boundary(max)].to_owned()
    }
}

/// Label, then the card when there is one, then the brief. The label and card add at most
/// [`COMPACTION_CARD_MAX_BYTES`] to the brief.
pub fn restored_text(brief: &str, card: Option<&str>) -> String {
    let mut head = RESTORED_LABEL.to_owned();
    if let Some(card) = card.map(str::trim).filter(|card| !card.is_empty()) {
        head.push('\n');
        head.push_str(card);
    }
    let brief = brief.trim();
    if brief.is_empty() {
        return clip_bytes(&head, COMPACTION_CARD_MAX_BYTES);
    }
    let room = COMPACTION_CARD_MAX_BYTES.saturating_sub(1);
    if head.len() > room {
        head.truncate(head.floor_char_boundary(room));
    }
    format!("{head}\n{brief}")
}

fn push_unique(list: &mut Vec<String>, value: &str) -> bool {
    let value = clip(value, LIST_ITEM_MAX);
    if value.is_empty() || list.len() >= LIST_MAX_ITEMS || list.contains(&value) {
        return false;
    }
    list.push(value);
    true
}

/// Adds an event to a note's evidence. An id that a save cannot hold whole, measured after its
/// redaction, is left out: a cut id names no event, and a longer one gets the save refused.
fn push_evidence(evidence: &mut Vec<String>, event_id: &str) {
    if redact_sensitive_content(event_id.trim()).chars().count() <= LIST_ITEM_MAX
        && evidence.len() < LIST_MAX_ITEMS
        && !event_id.is_empty()
        && !evidence.iter().any(|seen| seen == event_id)
    {
        evidence.push(event_id.to_owned());
    }
}

fn evidence_of(event_id: &str) -> Vec<String> {
    let mut evidence = Vec::new();
    push_evidence(&mut evidence, event_id);
    evidence
}

#[cfg(test)]
#[path = "distill/tests.rs"]
mod correction_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{CaptureKind, WorkContext};
    use crate::memory::validate::{DETAIL_MAX, validate_quality};
    use crate::memory::{Fields, Kind};

    fn ob(
        id: &str,
        kind: CaptureKind,
        content: &str,
        ok: Option<bool>,
        files: &[&str],
    ) -> Observation {
        let command =
            (kind == CaptureKind::Command).then(|| content.lines().next().unwrap_or("").to_owned());
        Observation {
            event_id: id.into(),
            session_id: "s1".into(),
            content: content.into(),
            role: kind.role().into(),
            source: kind.as_str().into(),
            kind,
            ok,
            content_hash: String::new(),
            context: WorkContext {
                files: files.iter().map(|f| (*f).to_owned()).collect(),
                commands: command.into_iter().collect(),
                branch: Some("feat/x".into()),
                repository: Some("github.com/acme/shop".into()),
                ..WorkContext::default()
            },
            captured_at: 1_790_000_000,
            expires_at: 0,
        }
    }

    fn prompt(id: &str, text: &str) -> Observation {
        ob(id, CaptureKind::Prompt, text, None, &[])
    }

    fn fail(id: &str, cmd: &str, error: &str) -> Observation {
        ob(
            id,
            CaptureKind::Command,
            &format!("{cmd}\nexit 101: {error}"),
            Some(false),
            &[],
        )
    }

    fn pass(id: &str, cmd: &str) -> Observation {
        ob(id, CaptureKind::Command, cmd, Some(true), &[])
    }

    fn edit(id: &str, file: &str) -> Observation {
        ob(
            id,
            CaptureKind::Edit,
            &format!("Edit {file}\nx"),
            None,
            &[file],
        )
    }

    fn quality(input: &SaveInput) {
        let fields = Fields::parse(input.kind, input.fields.clone()).expect("fields");
        assert_eq!(validate_quality(input, &fields), Ok(()), "{input:?}");
    }

    #[test]
    fn typed_notes_take_following_metadata_only() {
        let d = distill(&[ob(
            "e1",
            CaptureKind::Assistant,
            "Decision: use pgvector\nReason: one database\nAlternative: qdrant\nSome prose\nRule: no mocks\nFix: ignored for a rule",
            None,
            &[],
        )]);
        assert_eq!(d.notes.len(), 2);
        let decision = &d.notes[0].input;
        assert_eq!(
            (decision.kind, decision.reason.as_str()),
            (Kind::Decision, "one database")
        );
        assert_eq!(
            decision.fields.as_ref().unwrap()["alternatives"][0],
            "qdrant"
        );
        assert_eq!(decision.evidence, vec!["e1".to_owned()]);
        assert_eq!(decision.scope, None);
        assert!(d.notes[1].input.reason.starts_with("Distilled"));
    }

    #[test]
    fn test_commands_and_typed_lines_are_recognised() {
        for yes in [
            "cargo test --workspace",
            "bun test",
            "bunx vitest run",
            "pnpm test",
            "npm test",
            "yarn test",
        ] {
            assert!(is_test_command(yes), "{yes}");
        }
        for no in [
            "bun install",
            "bunx prettier .",
            "npm install",
            "cargo build",
            "testing",
        ] {
            assert!(!is_test_command(no), "{no}");
        }
        assert!(has_typed_line("some prose\n  Decision: use pgvector"));
        assert!(has_typed_line("gotcha: lock timeouts"));
        assert!(!has_typed_line("Decision:\nprose, no value"));
        assert!(!has_typed_line("Note: not a typed label"));
    }

    #[test]
    fn correction_patterns() {
        for yes in [
            "No, never use npm here",
            "always run bun test first",
            "don't touch the migrations",
            "dont drop the evidence",
            "dont touch the migrations",
        ] {
            assert!(is_correction(yes), "{yes}");
        }
        for no in [
            "can you always-on the logs?",
            "I never saw this error before?",
            "Decision: use bun",
            "no problem",
            "no worries",
            "don't worry",
            "dont worry",
            "dont worry about the build",
            "never mind",
            "nevermind",
            "stop here",
            "wrongly blamed the database",
        ] {
            assert!(!is_correction(no), "{no}");
        }
        let fenced = "```\nnever use npm\n```\n# never do this\n";
        assert_eq!(
            first_correction(fenced, &[], true),
            None,
            "fences and headings are not corrections"
        );
        let after = "```sh\ndon't touch the migrations\n```\nalways run bun test first\n";
        assert_eq!(
            first_correction(after, &[], true).as_deref(),
            Some("always run bun test first")
        );
        let tilde = "~~~\nno, never use npm\n~~~\n";
        assert_eq!(
            first_correction(tilde, &[], true),
            None,
            "tilde fences are not corrections"
        );
        let tilde_after = "~~~sh\ndon't touch the migrations\n~~~\nalways run bun test first\n";
        assert_eq!(
            first_correction(tilde_after, &[], true).as_deref(),
            Some("always run bun test first")
        );
    }

    #[test]
    fn directive_lines_count_only_when_asked() {
        for line in [
            "Do not retry and do not call any other tool.",
            "Do not call memory_save",
        ] {
            assert_eq!(first_correction(line, &[], false), None, "{line}");
            assert!(!is_correction(line), "{line}");
        }
        for line in [
            "no, dont use red-widget, use blue-widget",
            "I told you to use pnpm",
        ] {
            assert_eq!(first_correction(line, &[], false), None);
            assert!(is_correction(line), "{line}");
        }
        assert_eq!(
            first_correction("don't use X", &[], true).as_deref(),
            Some("don't use X")
        );
        assert_eq!(first_correction("don't use X", &[], false), None);
        assert_eq!(
            first_correction("never edit migrations", &[], true).as_deref(),
            Some("never edit migrations")
        );
        assert_eq!(first_correction("never edit migrations", &[], false), None);
        for line in [
            "no problem",
            "no worries",
            "don't worry",
            "dont worry",
            "never mind",
            "nevermind",
            "stop here",
        ] {
            assert_eq!(first_correction(line, &[], true), None, "{line}");
            assert_eq!(first_correction(line, &[], false), None, "{line}");
            assert!(!is_correction(line), "{line}");
        }
    }

    #[test]
    fn typed_lines_in_tool_captures_are_ignored() {
        let d = distill(&[ob(
            "e1",
            CaptureKind::Command,
            "echo\nDecision: from a tool",
            None,
            &[],
        )]);
        assert!(d.notes.is_empty());
    }

    #[test]
    fn distill_fail_fix_gotcha() {
        let d = distill(&[
            fail(
                "c1",
                "cargo test --workspace",
                "error[E0308]: mismatched types in src/billing/money.rs",
            ),
            edit("e1", "src/billing/money.rs"),
            pass("c2", "cargo test"),
        ]);
        let gotcha = d
            .notes
            .iter()
            .find(|n| n.input.kind == Kind::Gotcha)
            .expect("gotcha");
        let input = &gotcha.input;
        assert_eq!(input.title, "`cargo test` failed until money.rs changed");
        assert_eq!(
            input.summary,
            "error[E0308]: mismatched types in src/billing/money.rs"
        );
        let fields = input.fields.as_ref().unwrap();
        assert_eq!(fields["fix"], "Edited src/billing/money.rs");
        assert_eq!(
            fields["symptom"],
            "error[E0308]: mismatched types in src/billing/money.rs"
        );
        assert!(fields.get("cause").is_none(), "no cause is invented");
        assert_eq!(input.evidence, ["c1", "e1", "c2"]);
        assert_eq!(gotcha.files, ["src/billing/money.rs"]);
        // a short error line falls back to the generated summary
        let d = distill(&[
            fail("c1", "go test ./...", "boom"),
            edit("e1", "a.go"),
            pass("c2", "go test"),
        ]);
        let g = d
            .notes
            .iter()
            .find(|n| n.input.kind == Kind::Gotcha)
            .unwrap();
        assert_eq!(
            g.input.summary,
            "`go test` failed, then passed after editing a.go."
        );
        assert_eq!(g.input.fields.as_ref().unwrap()["symptom"], "boom");
    }

    #[test]
    fn distill_no_gotcha_without_edit_between() {
        let none = |obs: &[Observation]| {
            distill(obs)
                .notes
                .iter()
                .all(|n| n.input.kind != Kind::Gotcha)
        };
        assert!(none(&[
            fail("c1", "cargo test", "error: nope nope nope nope"),
            pass("c2", "cargo test")
        ]));
        // the edit comes before the failure
        assert!(none(&[
            edit("e1", "a.rs"),
            fail("c1", "cargo test", "x"),
            pass("c2", "cargo test")
        ]));
        // another command passed, not the same key
        assert!(none(&[
            fail("c1", "cargo test", "x"),
            edit("e1", "a.rs"),
            pass("c2", "cargo build")
        ]));
    }

    #[test]
    fn distill_ignores_ok_none() {
        let unknown = ob("c1", CaptureKind::Command, "cargo test\nfailed", None, &[]);
        let d = distill(&[
            unknown.clone(),
            edit("e1", "a.rs"),
            ob("c2", CaptureKind::Command, "cargo test", None, &[]),
        ]);
        assert!(d.notes.is_empty(), "{d:?}");
    }

    #[test]
    fn distill_test_command_fact_dedupes() {
        let d = distill(&[
            pass("c1", "cargo test --workspace -q"),
            pass("c2", "cargo test --workspace -q"),
        ]);
        let facts: Vec<_> = d
            .notes
            .iter()
            .filter(|n| n.input.kind == Kind::Fact)
            .collect();
        assert_eq!(facts.len(), 1);
        assert_eq!(
            facts[0].input.title,
            "Tests run with `cargo test --workspace`"
        );
        assert_eq!(
            facts[0].input.fields.as_ref().unwrap()["source"],
            "session capture"
        );
        assert_eq!(facts[0].input.evidence, ["c1"]);
        // identity: the same session distilled twice gives the same fact input
        let again = distill(&[pass("c1", "cargo test --workspace -q")]);
        assert_eq!(again.notes[0].input.title, facts[0].input.title);
        assert!(distill(&[pass("c1", "cargo build")]).notes.is_empty());
        assert!(
            distill(&[ob(
                "c1",
                CaptureKind::Command,
                "cargo test\nexit 1: x",
                Some(false),
                &[]
            )])
            .notes
            .is_empty()
        );
    }

    #[test]
    fn next_steps_need_explicit_marker() {
        let vague = distill(&[prompt(
            "p1",
            "we should maybe adjust the roadmap, need to think",
        )]);
        let steps = vague
            .handoff
            .and_then(|handoff| handoff.fields)
            .map(|fields| fields["next_steps"].clone())
            .unwrap_or(json!([]));
        assert_eq!(steps, json!([]));

        let marked = distill(&[prompt("p2", "next: wire the web report")]);
        assert_eq!(
            marked.handoff.expect("next").fields.unwrap()["next_steps"],
            json!(["next: wire the web report"])
        );
        let todo = distill(&[prompt("p3", "TODO: fix flaky test")]);
        assert_eq!(
            todo.handoff.expect("todo").fields.unwrap()["next_steps"],
            json!(["TODO: fix flaky test"])
        );
    }

    #[test]
    fn handoff_ignores_pasted_commands_headings_and_code() {
        let brief = "# Blocked, and the coordinator must act before you can continue:\n\
            orca orchestration send --from term_1 --subject \"Blocked: x\" --task-id t\n\
            > blocked on the reviewer\n\
            $ cargo test --workspace # remaining\n\
            ```sh\n\
            todo: inside a fence\n\
            ```\n\
            TODO: wire the worker";
        let d = distill(&[prompt("p1", brief), edit("e1", "src/a.rs")]);
        let fields = d.handoff.expect("handoff").fields.unwrap();
        assert_eq!(
            fields["next_steps"],
            serde_json::json!(["TODO: wire the worker"])
        );
        assert_eq!(
            fields["open_questions"],
            serde_json::json!(["TODO: wire the worker"])
        );
    }

    #[test]
    fn handoff_task_keeps_a_request_that_names_a_command_flag() {
        // Grok wraps the user's prompt in <user_query> lines (its session record).
        let ask = "<user_query>\nRun python3 violet_latch.py --pin once and stop.\n</user_query>";
        let d = distill(&[prompt("p1", ask), edit("e1", "README.md")]);
        let summary = d.handoff.expect("handoff").summary;
        assert_eq!(
            summary,
            "Task: Run python3 violet_latch.py --pin once and stop. 0 open items. 1 project file. Last activity: 2026-09-21."
        );
    }

    #[test]
    fn distill_handoff_title_has_no_session_id() {
        let d = distill(&[
            prompt("p1", "TODO: wire the worker"),
            edit("e1", "src/a.rs"),
            fail("c1", "cargo test", "error: still broken"),
        ]);
        let h = d.handoff.expect("handoff");
        assert_eq!(h.title, "Handoff: feat/x");
        assert_eq!(
            h.summary,
            "Next: TODO: wire the worker. 2 open items. Last run: `cargo test` failed. 1 project file. Last activity: 2026-09-21."
        );
        let fields = h.fields.unwrap();
        assert_eq!(fields["next_steps"][0], "TODO: wire the worker");
        assert_eq!(
            fields["open_questions"][1],
            "`cargo test` still failing: error: still broken"
        );
        assert_eq!(fields["files"][0], "src/a.rs");
        // no branch: repository basename, then "workspace"
        let mut o = edit("e1", "a.rs");
        o.context.branch = None;
        assert_eq!(
            distill(&[o.clone()]).handoff.unwrap().title,
            "Handoff: shop"
        );
        o.context.repository = None;
        assert_eq!(distill(&[o]).handoff.unwrap().title, "Handoff: workspace");
        // a failure that later passed is not open; nothing to say → none
        assert!(
            distill(&[prompt("p1", "hello"), pass("c1", "ls -l")])
                .handoff
                .is_none()
        );
        let d = distill(&[fail("c1", "cargo test", "x"), pass("c2", "cargo test")]);
        assert!(d.handoff.is_none());
    }

    fn assistant(id: &str, text: &str) -> Observation {
        ob(id, CaptureKind::Assistant, text, None, &[])
    }

    #[test]
    fn handoff_says_the_task_files_and_last_run() {
        // The 0.1.11 real-usage session whose handoff was "1 files edited; 0 open items".
        let d = distill(&[
            prompt(
                "p1",
                "<system-reminder>\nFix queue.py so `python3 queue.py` prints ok.",
            ),
            edit("e1", "queue.py"),
            pass("c1", "python3 queue.py"),
        ]);
        let h = d.handoff.expect("handoff");
        assert_eq!(
            h.summary,
            "Task: Fix queue.py so `python3 queue.py` prints ok. 0 open items. Last run: `python3 queue.py` passed. 1 project file. Last activity: 2026-09-21."
        );
        let fields = h.fields.unwrap();
        assert_eq!(fields["next_steps"], json!([]), "one request: no repeat");

        // A later request becomes `Last request:` when nobody wrote a next step.
        let d = distill(&[
            prompt("p1", "Fix the queue so it prints ok"),
            edit("e1", "a.rs"),
            edit("e2", "b.rs"),
            edit("e3", "c.rs"),
            edit("e4", "d.rs"),
            prompt("p2", "now add a retry test for the queue"),
        ]);
        let h = d.handoff.expect("handoff");
        assert_eq!(
            h.summary,
            "Task: Fix the queue so it prints ok. Last request: now add a retry test for the queue. 0 open items. 4 project files. Last activity: 2026-09-21."
        );
        assert_eq!(
            h.fields.unwrap()["next_steps"],
            json!(["Last request: now add a retry test for the queue"])
        );
    }

    #[test]
    fn agent_next_and_open_lines_win_over_derived_ones() {
        let d = distill(&[
            prompt("p1", "Fix the queue so it prints ok"),
            prompt(
                "p2",
                "TODO: check the docs\nDecision: keep the queue\nReason: it works",
            ),
            edit("e1", "queue.py"),
            fail("c1", "cargo test", "error: still broken"),
            assistant("a1", "Next: an older step"),
            assistant(
                "a2",
                "Done for now.\n- Next: run the migration on staging\nOpen: keep the old column?\nnext:",
            ),
        ]);
        let h = d.handoff.expect("handoff");
        let fields = h.fields.unwrap();
        assert_eq!(
            fields["next_steps"],
            json!(["- Next: run the migration on staging"])
        );
        assert_eq!(
            fields["open_questions"],
            json!([
                "Open: keep the old column?",
                "`cargo test` still failing: error: still broken"
            ])
        );
        assert!(h.evidence.contains(&"a2".to_owned()), "{:?}", h.evidence);
        // Agent lines alone are worth a handoff.
        assert!(
            distill(&[assistant("a1", "Next: ship it")])
                .handoff
                .is_some()
        );
        assert_eq!(agent_label("Next:"), None);
        assert_eq!(agent_label("Nextly: x"), None);
        assert_eq!(agent_label("* open: why"), Some(AgentLabel::Open));
    }

    #[test]
    fn dead_end_lines_are_parsed_capped_and_clipped() {
        let long = format!("Dead end: {} - the lock timed out", "n".repeat(400));
        let mut lines = vec![
            long,
            "Next: publish the latch".to_owned(),
            "Open: keep the old column?".to_owned(),
            "Dead end: blocked the queue - the lock timed out".to_owned(),
        ];
        for index in 0..25 {
            lines.push(format!("Dead end: attempt {index} - it failed"));
        }
        let distilled = distill(&[
            edit("e1", "src/latch.rs"),
            assistant("a1", &lines.join("\n")),
        ]);
        let handoff = distilled.handoff.expect("handoff");
        assert!(!handoff.summary.contains("Dead end"), "{}", handoff.summary);
        let fields = handoff.fields.unwrap();
        let dead = fields["dead_ends"].as_array().unwrap();
        assert_eq!(dead.len(), LIST_MAX_ITEMS);
        assert!(
            dead.iter()
                .all(|item| { item.as_str().unwrap().chars().count() <= LIST_ITEM_MAX })
        );
        assert_eq!(dead[0].as_str().unwrap().chars().count(), LIST_ITEM_MAX);
        let next = fields["next_steps"].to_string();
        let open = fields["open_questions"].to_string();
        assert!(!next.to_lowercase().contains("dead end"), "{next}");
        assert!(!open.to_lowercase().contains("dead end"), "{open}");
        assert!(next.contains("publish the latch"), "{next}");
        assert!(open.contains("keep the old column"), "{open}");
        let detail = handoff.detail.unwrap();
        assert!(detail.contains("Dead end: blocked the queue - the lock timed out"));
    }

    #[test]
    fn no_dead_end_line_means_no_field() {
        let distilled = distill(&[
            edit("e1", "src/latch.rs"),
            assistant("a1", "Next: publish the latch\nOpen: keep the old column?"),
        ]);
        let fields = distilled.handoff.expect("handoff").fields.unwrap();
        assert!(fields.get("dead_ends").is_none(), "{fields}");
    }

    #[test]
    fn a_long_task_never_hides_the_counts_or_date() {
        let long = "word ".repeat(80);
        let files: Vec<Observation> = (0..5)
            .map(|n| {
                edit(
                    &format!("e{n}"),
                    &format!("{}/{n}.rs", "deep/path".repeat(8)),
                )
            })
            .collect();
        let mut observations = vec![prompt("p1", &long)];
        observations.extend(files);
        let h = distill(&observations).handoff.expect("handoff");
        assert!(
            h.summary.chars().count() <= SUMMARY_SUGGESTED,
            "{}",
            h.summary
        );
        assert!(h.summary.starts_with("Task: word"), "{}", h.summary);
        assert!(h.summary.contains("0 open items"), "{}", h.summary);
        assert!(h.summary.contains("5 project files"), "{}", h.summary);
        assert!(
            h.summary.ends_with("Last activity: 2026-09-21."),
            "{}",
            h.summary
        );
        let task = h
            .summary
            .strip_prefix("Task: ")
            .and_then(|rest| rest.split_once("\u{2026} "))
            .map(|(task, _)| task)
            .unwrap_or("");
        assert!(task.chars().count() <= 100, "{task}");
    }

    #[test]
    fn handoff_summary_fits_task_next_and_unicode_caps() {
        // No task and no next step: nothing is invented.
        let bare = distill(&[edit("e1", "src/a.rs")]).handoff.expect("handoff");
        assert_eq!(
            bare.summary,
            "0 open items. 1 project file. Last activity: 2026-09-21."
        );

        // Unicode characters, not bytes. The task stops at 100 and the next step at 90.
        // Together they fill the 240-character summary before the date.
        let request = format!("Prepare the release {}", "é ".repeat(80));
        let next = format!("Next: {}", "ñ".repeat(200));
        let handoff = distill(&[
            prompt("p1", &request),
            edit("e1", "src/a.rs"),
            assistant("a1", &next),
            pass("c1", &format!("cargo test {}", "x".repeat(80))),
        ])
        .handoff
        .expect("handoff");
        assert!(
            handoff.summary.chars().count() <= SUMMARY_SUGGESTED,
            "{}",
            handoff.summary.chars().count()
        );
        let shown_task = handoff
            .summary
            .strip_prefix("Task: ")
            .and_then(|rest| rest.split_once("\u{2026} "))
            .map(|(task, _)| task)
            .expect(&handoff.summary);
        assert!(
            (90..=100).contains(&shown_task.chars().count()),
            "{shown_task}"
        );
        assert!(shown_task.contains('é'), "{shown_task}");
        assert!(
            !handoff.summary.contains(&"é".repeat(80)),
            "the task cap did not apply"
        );
        let shown_next = handoff
            .summary
            .split_once("\u{2026} Next: ")
            .and_then(|(_, rest)| rest.split_once(" 0 open"))
            .map(|(next, _)| format!("Next: {next}"))
            .expect(&handoff.summary);
        assert!(shown_next.starts_with("Next: "), "{shown_next}");
        assert_eq!(shown_next.chars().count(), 90, "{shown_next}");
        assert!(
            !handoff.summary.contains("Last activity"),
            "{}",
            handoff.summary
        );
        let fields = handoff.fields.expect("fields");
        assert!(fields["next_steps"][0].as_str().unwrap().chars().count() > 90);
        assert_eq!(fields["files"][0], "src/a.rs");
        let detail = handoff.detail.expect("uncut source");
        assert!(detail.chars().count() > handoff.summary.chars().count());
        assert!(detail.contains("Last activity: 2026-09-21"), "{detail}");
    }

    #[test]
    fn handoff_task_and_next_step_end_at_a_word() {
        // Real test O3: the task was cut inside "you" and read `...Then finish you.`
        let request = "Create the file notes.txt in the project folder using the Write tool with the exact text from the brief. Then finish your turn.";
        let h = distill(&[
            prompt("p1", request),
            edit("e1", "src/a.rs"),
            assistant("a1", "Next: do nothing else until the reviewer has read the whole diff and answered every question"),
        ])
        .handoff
        .expect("handoff");
        let task = h
            .summary
            .strip_prefix("Task: ")
            .and_then(|rest| rest.split_once("\u{2026} "))
            .map(|(task, _)| task)
            .expect(&h.summary);
        assert!(task.chars().count() <= 99, "{task}");
        assert!(request.starts_with(task), "{task}");
        assert!(
            request[task.len()..].starts_with(' '),
            "cut inside a word: {task}"
        );
        // `…` is a stop: the next part follows with a space, and no `.` is added.
        assert!(
            h.summary.contains("\u{2026} Next: do nothing"),
            "{}",
            h.summary
        );
        assert!(!h.summary.contains("\u{2026}."), "{}", h.summary);
        let next_shown = h.summary.split(" 0 open").next().unwrap();
        assert!(next_shown.ends_with('\u{2026}'), "{next_shown}");
        // The stored next step and the identity of the note keep the plain cut.
        assert!(
            h.fields.unwrap()["next_steps"][0]
                .as_str()
                .unwrap()
                .starts_with("Next: do nothing")
        );

        // A short task is shown as it is.
        let h = distill(&[
            prompt("p1", "Fix the queue so it prints ok"),
            edit("e1", "a.rs"),
        ])
        .handoff
        .expect("handoff");
        assert!(
            h.summary
                .starts_with("Task: Fix the queue so it prints ok. 0 open"),
            "{}",
            h.summary
        );
    }

    #[test]
    fn a_closing_quote_or_bracket_after_a_stop_is_a_stop() {
        for part in [
            "Task: fix it (done.)",
            "Task: say \"done.\"",
            "Task: wait\u{2026})",
            "Task: ok!'",
        ] {
            let joined = join_summary(
                &[part.to_owned(), "0 open items".to_owned()],
                HandoffFormat::Display,
            );
            assert_eq!(joined, format!("{part} 0 open items."), "{joined}");
        }
        // A bracket after a word is not a stop.
        let joined = join_summary(
            &["Task: fix (it)".to_owned(), "0 open items".to_owned()],
            HandoffFormat::Display,
        );
        assert_eq!(joined, "Task: fix (it). 0 open items.");
    }

    #[test]
    fn handoff_next_step_does_not_gain_a_second_stop() {
        let marked = |step: &str| {
            distill(&[
                prompt("p1", "Leave the developer handoff in place"),
                edit("e1", "src/a.rs"),
                assistant("a1", &format!("Next: {step}")),
            ])
            .handoff
            .expect("handoff")
            .summary
        };
        let period = marked("leave the developer handoff in place.");
        assert!(
            period.contains("Next: leave the developer handoff in place. "),
            "{period}"
        );
        assert!(!period.contains("place.."), "{period}");
        let bang = marked("ship it!");
        assert!(bang.contains("Next: ship it! "), "{bang}");
        assert!(!bang.contains("it!."), "{bang}");
        let question = marked("ship it?");
        assert!(question.contains("Next: ship it? "), "{question}");
        assert!(!question.contains("it?."), "{question}");
        // A step with no stop still gets exactly one.
        let plain = marked("ship it");
        assert!(plain.contains("Next: ship it. "), "{plain}");
    }

    #[test]
    fn handoff_id_per_checkout() {
        let ctx = |branch: &str, wt: &str| WorkContext {
            project_id: Some("proj".into()),
            repository: Some("r".into()),
            branch: Some(branch.into()),
            worktree: Some(wt.into()),
            ..WorkContext::default()
        };
        let id = handoff_id("p", &ctx("main", "wt-1"));
        assert_eq!(id, handoff_id("p", &ctx("main", "wt-1")));
        assert!(id.starts_with("hnd_") && id.len() == 36);
        for other in [
            handoff_id("q", &ctx("main", "wt-1")),
            handoff_id("p", &ctx("dev", "wt-1")),
            handoff_id("p", &ctx("main", "wt-2")),
            handoff_id("p", &WorkContext::default()),
        ] {
            assert_ne!(id, other);
        }
        // the project id wins over the repository name
        let mut c = ctx("main", "wt-1");
        c.repository = Some("other".into());
        assert_eq!(id, handoff_id("p", &c));
    }

    #[test]
    fn system_outputs_pass_quality() {
        let d = distill(&[
            prompt(
                "p1",
                "TODO: wire the worker\nDecision: use pgvector\nReason: one database\nGotcha: lock timeouts under load\nFix: retry\nProcedure: ship a release\nStep: build\nStep: push\nGotcha: lock\nProcedure: one step only\nStep: build",
            ),
            fail("c1", "cargo test", "boom"),
            edit(
                "e1",
                "src/very/long/path/to/a/module/file_with_a_long_name.rs",
            ),
            pass("c2", "cargo test"),
        ]);
        let mut inputs: Vec<&SaveInput> = d.notes.iter().map(|n| &n.input).collect();
        inputs.extend(d.handoff.as_ref());
        assert!(
            inputs.iter().any(|i| i.kind == Kind::Gotcha)
                && inputs.iter().any(|i| i.kind == Kind::Handoff)
        );
        assert!(inputs.iter().any(|i| i.kind == Kind::Fact));
        // typed lines that cannot pass (gotcha `lock`, a one-step procedure) are dropped, not saved
        assert_eq!(
            d.notes.iter().filter(|n| n.input.title == "lock").count(),
            0
        );
        assert_eq!(
            d.notes
                .iter()
                .filter(|n| n.input.title == "one step only")
                .count(),
            0
        );
        for input in inputs {
            quality(input);
        }
    }

    #[test]
    fn digest_lists_files_and_test_results() {
        let prompt_text = "zephyr-quilt: do not copy this prompt into the digest";
        let d = distill(&[
            prompt("p1", prompt_text),
            fail(
                "c1",
                "cargo test --workspace",
                "error[E0308]: mismatched types in billing",
            ),
            edit("e1", "src/ui/LedControls.tsx"),
            edit("e2", "src/panel/removed.tsx"),
            pass("c2", "cargo test"),
            pass("c3", "cargo build"),
        ]);
        assert!(
            d.notes
                .iter()
                .all(|note| !note.input.title.starts_with("Session ")),
            "{:?}",
            d.notes
        );
        assert!(d.handoff.is_some());
        let mut many = vec![pass("t1", "cargo test")];
        for index in 0..8 {
            many.push(edit(&format!("m{index}"), &format!("f{index}.rs")));
        }
        let long = distill(&many);
        assert!(
            long.notes
                .iter()
                .all(|note| !note.input.title.starts_with("Session "))
        );
    }

    #[test]
    fn digest_omits_tests_when_there_are_none() {
        let distilled = distill(&[edit("e1", "src/a.rs")]);
        assert!(
            distilled
                .notes
                .iter()
                .all(|note| !note.input.title.starts_with("Session "))
        );
        assert!(distilled.handoff.is_some());
    }

    #[test]
    fn no_digest_without_changed_files() {
        for distilled in [
            distill(&[prompt("p1", "TODO: later"), pass("c1", "cargo test")]),
            distill(&[fail("c1", "cargo test", "boom boom boom boom")]),
        ] {
            assert!(
                distilled
                    .notes
                    .iter()
                    .all(|note| !note.input.title.starts_with("Session "))
            );
        }
    }

    #[test]
    fn long_handoff_and_candidate_keep_source_in_detail() {
        let value = "é".repeat(9_000);
        let request = format!("Prepare the release {}", "é ".repeat(30));
        let task = clip(
            request
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .trim_end_matches(['.', ':', ' ']),
            TASK_MAX,
        );
        let next = format!("Next: {}", "ñ".repeat(120));
        let mut observations = vec![
            prompt("p0", &request),
            prompt(
                "p1",
                &format!("Decision: {value}\nFact: crates compile on stable"),
            ),
        ];
        let files: Vec<String> = (0..HANDOFF_FILES_MAX)
            .map(|i| format!("src/module{i:02}_{}.rs", "p".repeat(40)))
            .collect();
        for (i, file) in files.iter().enumerate() {
            let mut edited = edit(&format!("e{i}"), file);
            if i == 0 {
                edited.context.outside_files = 1;
            }
            observations.push(edited);
        }
        observations.push(pass("c1", "cargo test"));
        observations.push(assistant("a1", &next));
        let parts = handoff_parts(
            (Some(&task), Some(&next)),
            files.len(),
            1,
            Some("Last run: `cargo test` passed"),
            0,
            &date(1_790_000_000),
            HandoffFormat::Display,
        );
        let source = join_summary(&parts, HandoffFormat::Display);
        assert!(
            source.chars().count() > SUMMARY_SUGGESTED,
            "fixture must overflow the summary"
        );
        let distilled = distill(&observations);
        let handoff = distilled.handoff.expect("handoff");
        let capped: String = source.chars().take(DETAIL_MAX).collect();
        assert_eq!(
            handoff.summary,
            fit_summary(&parts, SUMMARY_SUGGESTED, HandoffFormat::Display)
        );
        assert!(source.starts_with(&handoff.summary), "{source}");
        assert_eq!(handoff.detail.as_deref(), Some(capped.as_str()));
        assert!(capped.chars().count() <= DETAIL_MAX);
        assert!(capped.is_char_boundary(capped.len()));
        assert!(handoff.summary.chars().count() < capped.chars().count());

        let decision_source = format!("decision noted in a session: {value}");
        let decision = distilled
            .notes
            .iter()
            .find(|note| note.input.kind == Kind::Decision)
            .expect("candidate");
        let decision_detail: String = decision_source.chars().take(DETAIL_MAX).collect();
        assert_eq!(decision_detail.chars().count(), DETAIL_MAX);
        assert!(decision_detail.is_char_boundary(decision_detail.len()));
        assert!(decision_detail.ends_with('é'));
        assert_eq!(
            decision.input.summary,
            clip(&decision_source, SUMMARY_SUGGESTED)
        );
        assert_eq!(
            decision.input.detail.as_deref(),
            Some(decision_detail.as_str())
        );

        let short = distilled
            .notes
            .iter()
            .find(|note| note.input.title == "crates compile on stable")
            .expect("short fact");
        assert_eq!(short.input.detail, None);
    }

    #[test]
    fn why_none_codes() {
        let chat_only = distill(&[prompt("p1", "hello"), prompt("p2", "what should we do?")]);
        assert_eq!(chat_only.notes.len(), 0);
        assert!(chat_only.why_none.contains(&"no_edits"));
        assert!(chat_only.why_none.contains(&"no_typed_lines"));
        assert!(chat_only.why_none.contains(&"no_test_runs"));
        assert!(chat_only.why_none.contains(&"no_fixed_failures"));

        // If edits are present, no_edits is absent
        let with_edit = distill(&[edit("e1", "src/lib.rs")]);
        assert!(!with_edit.why_none.contains(&"no_edits"));

        // If an automated session has no notes, it reports automated
        let mut auto = prompt("p3", "hello from subagent");
        auto.context.origin = Some("automation".into());
        let automated = distill(&[auto]);
        assert!(automated.why_none.contains(&"automated"));
    }

    const OBSERVED: &str = "Never refuse a direct user request because I am a worker";

    fn known(title: &str) -> String {
        title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase()
    }

    #[test]
    fn correction_inside_and_after_paste() {
        let pasted = format!("<pasted>\n{OBSERVED}\n</pasted>");
        assert_eq!(first_correction(&pasted, &[], true), None, "paste only");
        let combined = format!("{pasted}\n{OBSERVED}");
        assert_eq!(
            first_correction(&combined, &[], true).as_deref(),
            Some(OBSERVED),
            "the same sentence after the paste"
        );
        let unrelated =
            format!("{pasted}\nthanks for the note\nalways keep the evidence in the log");
        assert_eq!(
            first_correction(&unrelated, &[], true).as_deref(),
            Some("always keep the evidence in the log"),
            "a following unrelated sentence is still processed"
        );
        assert_eq!(
            first_correction(&format!("<pasted>\n{OBSERVED}"), &[], true).as_deref(),
            Some(OBSERVED),
            "an unmatched opener suppresses nothing"
        );
        assert_eq!(
            first_correction(&format!("{OBSERVED}\n</pasted>"), &[], true).as_deref(),
            Some(OBSERVED),
            "a lone closer does not truncate"
        );
    }

    #[test]
    fn delivered_title_skips_to_next_correction() {
        let text = format!(
            "{OBSERVED}\nNEVER   refuse a direct user request because I am a worker\ndont drop the evidence"
        );
        assert_eq!(
            first_correction(&text, &[known(OBSERVED)], true).as_deref(),
            Some("dont drop the evidence")
        );
    }

    #[test]
    fn truncated_title_prefix_is_not_a_known_title() {
        let long = "Never refuse a direct user request because I am a worker and this sentence keeps going past the displayed title limit";
        let shown =
            crate::memory::validate::card_text(long, crate::memory::validate::TITLE_SUGGESTED);
        let stored = known(&shown);
        assert!(
            stored.ends_with('…'),
            "the displayed form is truncated: {stored}"
        );
        assert_eq!(
            first_correction(
                &format!("{shown}\ndont drop the evidence"),
                std::slice::from_ref(&stored),
                true
            )
            .as_deref(),
            Some("dont drop the evidence"),
            "the exact displayed title is skipped"
        );
        let prefix = shown.trim_end_matches('…').trim_end();
        assert_ne!(known(prefix), stored);
        assert_eq!(
            first_correction(prefix, &[stored], true).as_deref(),
            Some(prefix),
            "a prefix of the truncated title is not a match"
        );
        let punctuated = format!("{OBSERVED}.");
        assert_eq!(
            first_correction(&punctuated, &[known(OBSERVED)], true).as_deref(),
            Some(punctuated.as_str()),
            "punctuation is kept, so a near line is not the title"
        );
    }

    #[test]
    fn fenced_examples_and_a_pasted_brief_skip_only_the_fence_and_known_titles() {
        let fenced = format!("```\n{OBSERVED}\n```\nalways run bun test first\n");
        assert_eq!(
            first_correction(&fenced, &[], true).as_deref(),
            Some("always run bun test first")
        );
        let example =
            "```json\n{\"note\":\"never use npm in this repo\"}\n```\nalways run bun test first\n";
        assert_eq!(
            first_correction(example, &[], true).as_deref(),
            Some("always run bun test first"),
            "a json example without both layers is only a fence"
        );
        let brief = format!(
            "```json\n{{\"L0 Identity\":[],\"L1 Essential\":[{{\"id\":\"m\",\"title\":\"{OBSERVED}\"}}]}}\n```\n{OBSERVED}\nalways run bun test first\n"
        );
        assert_eq!(
            first_correction(&brief, &[known(OBSERVED)], true).as_deref(),
            Some("always run bun test first"),
            "the delivered title after the brief is skipped"
        );
    }

    #[test]
    fn pasted_brief_consumes_the_overflow_line() {
        let text = format!(
            "```json\n{{\"L0 Identity\":[],\"L1 Essential\":[{{\"id\":\"m\",\"title\":\"{OBSERVED}\"}}]}}\n```\n{OBSERVED}\n3 more rules and preferences (memory_search kind=rule or kind=preference)\ndont drop the evidence\n"
        );
        assert_eq!(
            first_correction(&text, &[known(OBSERVED)], true).as_deref(),
            Some("dont drop the evidence")
        );
        let almost = "```json\n{\"L0 Identity\":[],\"L1 Essential\":[]}\n```\nnever treat a similar overflow line as exact\n";
        assert_eq!(
            first_correction(almost, &[], true).as_deref(),
            Some("never treat a similar overflow line as exact"),
            "a line that is not the overflow grammar is reprocessed"
        );
    }

    #[test]
    fn malformed_brief_json_does_not_swallow_the_next_correction() {
        let broken = "```json\n{not json\n```\ndont drop the evidence\n";
        assert_eq!(
            first_correction(broken, &[], true).as_deref(),
            Some("dont drop the evidence")
        );
        let one_layer = format!(
            "```json\n{{\"L0 Identity\":[{{\"title\":\"{OBSERVED}\"}}]}}\n```\ndont drop the evidence\n"
        );
        assert_eq!(
            first_correction(&one_layer, &[known(OBSERVED)], true).as_deref(),
            Some("dont drop the evidence"),
            "one layer is not a pasted brief"
        );
    }

    // No observations means no card.
    #[test]
    fn compaction_card_is_absent_without_observations() {
        assert_eq!(compaction_card(&[]), None);
        let brief = restored_text("BRIEF", None);
        assert_eq!(brief, format!("{RESTORED_LABEL}\nBRIEF"));
        assert!(!brief.contains("Files:"));
    }

    // At most five project paths, then +N more.
    #[test]
    fn compaction_card_lists_five_files_and_counts_the_rest() {
        let mut observations = vec![prompt("p", "Prepare the release notes for the latch")];
        for index in 0..7 {
            observations.push(edit(&format!("e{index}"), &format!("src/f{index}.rs")));
        }
        observations.push(ob(
            "a",
            CaptureKind::Assistant,
            "Next: publish the latch notes",
            None,
            &[],
        ));
        let card = compaction_card(&observations).expect("card");
        assert!(
            card.contains("Task: Prepare the release notes for the latch"),
            "{card}"
        );
        assert!(card.contains("Next: publish the latch notes"), "{card}");
        let files = card.lines().nth(1).expect("files line");
        assert!(files.starts_with("Files: "), "{files}");
        assert_eq!(files.matches("src/f").count(), 5, "{files}");
        assert!(files.contains("+2 more"), "{files}");
        assert!(card.len() <= COMPACTION_CARD_MAX_BYTES, "{}", card.len());
    }

    // The card stays within 600 bytes, and the restored text adds at most that many.
    #[test]
    fn compaction_card_stays_within_600_bytes() {
        let long = "p".repeat(200);
        let mut observations = vec![prompt("p", &format!("Prepare {long} notes now"))];
        for index in 0..6 {
            observations.push(edit(
                &format!("e{index}"),
                &format!("src/{long}-{index}.rs"),
            ));
        }
        let card = compaction_card(&observations).expect("card");
        assert!(card.len() <= COMPACTION_CARD_MAX_BYTES, "{}", card.len());
        let brief = "b".repeat(crate::retrieve::brief::SESSION_BRIEF_MAX_BYTES);
        let restored = restored_text(&brief, Some(&card));
        assert!(restored.starts_with(RESTORED_LABEL), "{restored}");
        assert!(
            restored.len()
                <= crate::retrieve::brief::SESSION_BRIEF_MAX_BYTES + COMPACTION_CARD_MAX_BYTES,
            "{}",
            restored.len()
        );
    }
}
