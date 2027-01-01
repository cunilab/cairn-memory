//! What 0.2.0 tells an agent at each event. The server picks, this computer tests the checks in the
//! checkout, prints whole memories, and then reports what it printed.

use super::{Hook, LATE_CALL_MIN, RECALL_TIMEOUT, budget, deadline, deny_tool, event, git, state};
use crate::Client;
use crate::v2::checks::Tester;
use crate::v2::here::Here;
use crate::v2::outside;
use crate::v2::ran::Advice;
use crate::v2::session::{Piece, first_time, pieces};
use cairn_core::account::ClientKind;
use cairn_core::capture::redact_sensitive_content;
use cairn_core::id::{now_seconds, sha256_hex};
use cairn_core::retrieve::prompt::bounded_query;
use cairn_core::v2::outside::{is_outside_command, is_outside_tool};
use cairn_core::v2::ran::{self, Heard, Ran};
use cairn_core::v2::recall::{self, Ask, Done, Item, Moment, Tested, Told};
use cairn_core::v2::{command, error};
use serde_json::json;
use std::cell::{OnceCell, RefCell};
use std::path::Path;
use std::time::Duration;

const RECALL: &str = "/cairn-memory/v2/recall";
/// All checks of one hook together. What isn't tested by then is marked.
const CHECKS: Duration = Duration::from_millis(100);
/// Of a longer command only the start is compared.
const COMMAND: usize = 2_000;
/// Files of one tool call that are asked about.
const FILES: usize = 3;
/// Programs that print a file. Some agents have no other way to read one.
const PRINT: [&str; 9] = [
    "cat", "head", "tail", "sed", "nl", "less", "bat", "more", "awk",
];

/// What one run of the hook has to remember until its text is printed.
pub(super) struct Saying {
    here: OnceCell<Here>,
    client: OnceCell<Client>,
    tester: RefCell<Tester>,
    pieces: RefCell<Vec<Piece>>,
    /// The opening is among them. Held until it is printed, so no other hook prints it too.
    opening: RefCell<Option<state::BriefLock>>,
}

impl Default for Saying {
    fn default() -> Self {
        Self {
            here: OnceCell::new(),
            client: OnceCell::new(),
            tester: RefCell::new(Tester::new(CHECKS)),
            pieces: RefCell::default(),
            opening: RefCell::default(),
        }
    }
}

impl Hook<'_> {
    fn here(&self) -> &Here {
        self.saying.here.get_or_init(|| {
            Here::find(
                &self.config,
                Some(self.agent),
                Some(&self.session_id),
                &self.cwd,
            )
        })
    }

    fn client_v2(&self) -> &Client {
        self.saying.client.get_or_init(|| {
            Client::identified(
                self.config.clone(),
                deadline(RECALL_TIMEOUT),
                self.agent,
                ClientKind::Hook,
            )
        })
    }

    /// Asks the server for one moment. Nothing in time means nothing to say.
    fn told(&self, ask: &Ask) -> Option<Told> {
        // Chats and mail come with the contract for places.
        if self.chat.is_some()
            || self.account_closed()
            || self.server_is_down()
            || !budget::fits(LATE_CALL_MIN)
        {
            return None;
        }
        let whole_time = budget::fits(deadline(RECALL_TIMEOUT));
        let at = self.here().at.header();
        let (reply, _, _) = self.client_v2().post_from(RECALL, &json!(ask), Some(&at));
        let reply = reply.inspect_err(|error| {
            self.note_closed(error);
            if whole_time {
                self.note_down(error);
            }
        });
        serde_json::from_value(reply.ok()?).ok()
    }

    fn ask(&self, moment: Moment) -> Ask {
        let (since, opened) = self
            .with_state(|state| (state.v2.since, state.v2.opened))
            .unwrap_or_default();
        Ask {
            moment,
            text: None,
            command: None,
            before: false,
            file: None,
            error: None,
            since,
            opened,
        }
    }

    fn test(&self, item: &Item) -> Tested {
        let mut tester = self.saying.tester.borrow_mut();
        tester.test(&self.config, self.here(), item)
    }

    /// One moment as text. `before` is what this agent gets too, and the server doesn't know of yet.
    fn moment(&self, ask: &Ask, before: &[Piece]) -> Vec<Piece> {
        self.moment_and_told(ask, before).0
    }

    fn moment_and_told(&self, ask: &Ask, before: &[Piece]) -> (Vec<Piece>, Told) {
        let Some(mut told) = self.told(ask) else {
            return Default::default();
        };
        if !told.lines.is_empty() {
            self.with_state(|state| {
                told.lines
                    .retain(|line| first_time(&mut state.v2.lines, line.clone()));
            });
        }
        let has = |code: &str| {
            before
                .iter()
                .flat_map(|piece| &piece.done.shown)
                .any(|shown| shown.code == code)
        };
        told.items
            .retain(|item| item.command.is_some() || !has(&item.code));
        let filled = recall::fill(ask.moment, &told, ask.file.as_deref(), |item| {
            self.test(item)
        });
        (pieces(ask.moment, &told, filled), told)
    }

    /// The opening, once, at the first event of this agent that carries text.
    fn opening(&self) -> Vec<Piece> {
        let compact = self.payload.text("source") == Some("compact");
        let now = match (self.agent, self.event) {
            ("claude" | "codex", "SessionStart") => true,
            ("grok", "SessionStart") => false,
            (_, "SessionStart") => compact,
            ("grok", event) => event == "PostToolUse",
            (_, "PreInvocation") => true,
            (_, "UserPromptSubmit") => self.payload.prompt_text().is_some(),
            _ => false,
        };
        let opened = || {
            self.with_state(|state| state.v2.opened.is_some())
                .unwrap_or(true)
        };
        if !now || opened() {
            return Vec::new();
        }
        let Ok(lock) = state::BriefLock::acquire(&self.state_dir(), &self.key) else {
            return Vec::new();
        };
        // Another hook may have printed it while this one came here.
        if opened() {
            return Vec::new();
        }
        let Some(told) = self.told(&self.ask(Moment::Opening)) else {
            return Vec::new();
        };
        let reminder = told.opening.as_ref().and_then(|it| it.reminder.clone());
        self.with_state(|state| {
            state.stop_nudge = reminder;
            // Part 2 of an opening whose part 1 nobody got.
            let opening = |piece: &Piece| piece.done.moment == Some(Moment::Opening);
            state.v2.held.retain(|piece| !opening(piece));
        });
        let mut filled = recall::open(&told, &[], |item| self.test(item));
        if let Some(opening) = &told.opening {
            self.saying.tester.borrow_mut().job.look = opening.look.clone();
        }
        // These two cut a long text, so each part comes with an event of its own.
        if !matches!(self.agent, "claude" | "codex" | "grok") {
            filled.parts = vec![recall::whole(&filled.parts)];
        }
        *self.saying.opening.borrow_mut() = Some(lock);
        crate::v2::stack::look(&self.config, self.here());
        let mut pieces = pieces(Moment::Opening, &told, filled);
        let rest = pieces.split_off(pieces.len().min(1));
        if !rest.is_empty() {
            self.with_state(|state| state.v2.held.extend(rest));
        }
        pieces
    }

    /// A message of the person, or an answer to a question of the agent.
    fn message(&self, text: &str, before: &[Piece]) -> Vec<Piece> {
        let text = redact_sensitive_content(text);
        if text.trim().is_empty() {
            return Vec::new();
        }
        if self.event == "PreInvocation" {
            // Antigravity sends the same message before each answer of the model.
            let key = sha256_hex(&[&text]);
            let again = self
                .with_state(|state| state.last_prompt_recall.replace(key.clone()) == Some(key))
                .unwrap_or(true);
            if again {
                return Vec::new();
            }
        }
        let ask = Ask {
            text: Some(bounded_query(&text).into_owned()),
            ..self.ask(Moment::Message)
        };
        self.moment(&ask, before)
    }

    /// Before a command: a rule with `stop` refuses it. True when it did.
    pub(super) fn stops(&self) -> bool {
        let Some(line) = self.command_line() else {
            return false;
        };
        let calm = calm(&line);
        if self
            .with_state(|state| state.v2.calm.contains(&calm))
            .unwrap_or(false)
        {
            return false;
        }
        let ask = Ask {
            command: Some(line),
            before: true,
            ..self.ask(Moment::Mistake)
        };
        let Some(told) = self.told(&ask) else {
            return false;
        };
        let filled = recall::fill(Moment::Mistake, &told, None, |item| self.test(item));
        let stop = told
            .items
            .iter()
            .find(|item| filled.shown.iter().any(|now| now.code == item.code));
        let Some(item) = stop else {
            if !told.warns {
                self.with_state(|state| first_time(&mut state.v2.calm, calm));
            }
            return false;
        };
        deny_tool(self.agent, &recall::stopped(item));
        self.saying
            .pieces
            .borrow_mut()
            .extend(pieces(Moment::Mistake, &told, filled));
        true
    }

    /// The command of this event, redacted.
    fn command_line(&self) -> Option<String> {
        let tool = self.payload.tool()?;
        let line = redact_sensitive_content(tool.shell_command()?);
        let line = event::truncate(line.trim(), COMMAND).to_owned();
        (!line.is_empty()).then_some(line)
    }

    /// After a command: what it does wrong, what helps when it failed, and what became of earlier ones.
    fn command(&self, before: &[Piece]) -> Vec<Piece> {
        let (Some(line), Some(tool)) = (self.command_line(), self.payload.tool()) else {
            return Vec::new();
        };
        let output = tool
            .failure_text(self.event == "PostToolUseFailure")
            .map(|_| tool.all_output());
        let error = output.as_ref().and_then(|output| {
            let top = self.top.as_deref().unwrap_or(&self.cwd);
            error::seen(&line, output, |file, number| {
                line_of(top, &self.cwd, file, number)
            })
        });
        let error = error.map(|mut error| {
            error.line = redact_sensitive_content(&error.line);
            error
        });
        // A host that says nothing about the result gives nothing to learn from.
        let worked = match output {
            Some(_) => Some(false),
            None => tool.ok().filter(|ok| *ok),
        };
        let mut all = Vec::new();
        if let Some(worked) = worked {
            let at_top = self.top.as_deref() == Some(self.cwd.as_path());
            let bytes = tool.all_output().len();
            let report = self.with_state(|state| {
                state
                    .v2
                    .ran
                    .command(&line, worked, error.as_ref(), bytes, at_top)
            });
            all.extend(report.filter(|report| !report.is_empty()).map(ran_piece));
        }
        if output.is_some() {
            let ask = Ask {
                command: Some(line.clone()),
                error: error.clone(),
                ..self.ask(Moment::Failed)
            };
            let (pieces, told) = self.moment_and_told(&ask, before);
            if let Some(error) = &error {
                let has = |code: &str| {
                    let mut shown = pieces.iter().flat_map(|piece| &piece.done.shown);
                    shown.any(|shown| shown.code == code && shown.command.is_none())
                };
                let advice = told
                    .items
                    .iter()
                    .filter(|item| has(&item.code))
                    .map(|item| Advice {
                        code: item.code.clone(),
                        names: ran::advice(&item.answer, &line),
                        followed: false,
                    });
                let advice: Vec<Advice> =
                    advice.filter(|advice| !advice.names.is_empty()).collect();
                // What a broken check took away was no help.
                let helped = pieces.iter().any(|piece| !piece.text.is_empty());
                let held = told.held.filter(|held| *held || helped);
                self.with_state(|state| state.v2.ran.failed(error, held, advice));
            }
            all.extend(pieces);
            return all;
        }
        // The hook before the command asked already.
        let calm = calm(&line);
        if self
            .with_state(|state| state.v2.calm.contains(&calm))
            .unwrap_or(false)
        {
            return all;
        }
        let ask = Ask {
            command: Some(line),
            ..self.ask(Moment::Mistake)
        };
        all.extend(self.moment(&ask, before));
        all
    }

    /// The agent read memories that it asked for.
    pub(super) fn searched(&self, tool: &event::Tool) {
        if let Some(text) = tool.whole_response() {
            self.with_state(|state| state.v2.ran.searched(&text));
        }
    }

    /// Words of a page, a mail or a foreign tool. What is saved with them later has no power.
    fn outside(&self) {
        let Some(tool) = self.payload.tool() else {
            return;
        };
        let brings =
            is_outside_tool(&tool.name) || tool.shell_command().is_some_and(is_outside_command);
        if brings {
            let text = tool.whole_response();
            outside::note(&self.config, self.agent, &self.session_id, text.as_deref());
        }
    }

    /// Files that this event read or changed, seen from the top of the checkout.
    fn files(&self) -> Vec<String> {
        let Some(tool) = self.payload.tool() else {
            return Vec::new();
        };
        let given: Vec<String> = if let Some(path) = tool.read_path() {
            vec![path.to_owned()]
        } else if tool.is_file_tool() {
            tool.edits().into_iter().map(|(path, _)| path).collect()
        } else {
            tool.shell_command().map(printed).unwrap_or_default()
        };
        let mut files = Vec::new();
        for path in given {
            let Some((path, real)) = git::repo_path(&path, &self.cwd, self.top.as_deref()) else {
                continue;
            };
            // The same file again says something new only after it changed.
            let state = real
                .as_deref()
                .and_then(|real| real.metadata().ok())
                .map(|meta| {
                    let changed = meta.modified().ok();
                    format!("{path} {} {changed:?}", meta.len())
                });
            let Some(state) = state else { continue };
            let new = self
                .with_state(|session| {
                    first_time(
                        &mut session.v2.files,
                        sha256_hex(&[&state])[..16].to_owned(),
                    )
                })
                .unwrap_or(false);
            if tool.is_file_tool() && tool.ok() != Some(false) {
                self.with_state(|session| session.v2.ran.edited(std::slice::from_ref(&path)));
            }
            if new && !files.contains(&path) {
                files.push(path);
            }
            if files.len() == FILES {
                break;
            }
        }
        files
    }

    /// Everything for this event, as one text. It counts as shown only after `said`.
    pub(super) fn speak(&self) -> Option<String> {
        if self.event == "SessionStart"
            && matches!(self.payload.text("source"), Some("compact" | "clear"))
        {
            self.with_state(|state| state.v2.shortened(now_seconds()));
        }
        let mut new = self.opening();
        let mut before: Vec<Piece> = self
            .with_state(|state| state.v2.held.clone())
            .unwrap_or_default();
        before.extend(new.clone());
        match self.event {
            "UserPromptSubmit" | "PreInvocation" => {
                if let Some(text) = self.payload.prompt_text() {
                    new.extend(self.message(text, &before));
                }
            }
            "PostToolUse" | "PostToolUseFailure" => {
                self.outside();
                let answer = self
                    .payload
                    .tool()
                    .and_then(|tool| tool.question_answer(self.agent));
                if let Some(answer) = answer {
                    new.extend(self.message(&answer, &before));
                } else {
                    let command = self.command(&before);
                    before.extend(command.clone());
                    new.extend(command);
                    for file in self.files() {
                        let ask = Ask {
                            file: Some(file),
                            ..self.ask(Moment::File)
                        };
                        let pieces = self.moment(&ask, &before);
                        let found = pieces.iter().any(|piece| !piece.text.is_empty());
                        new.extend(pieces);
                        if found {
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
        if !self.carries() {
            self.with_state(|state| state.v2.held.extend(new));
            return None;
        }
        // Part 2 of an opening waits for the next event, not for this one.
        let held = match self.saying.opening.borrow().is_some() {
            true => Vec::new(),
            false => self
                .with_state(|state| std::mem::take(&mut state.v2.held))
                .unwrap_or_default(),
        };
        let mut all = held;
        all.extend(new);
        let text = all
            .iter()
            .map(|piece| piece.text.as_str())
            .collect::<String>();
        self.saying.pieces.borrow_mut().extend(all);
        (!text.is_empty()).then(|| text.trim_end().to_owned())
    }

    /// The agent reads what this event prints.
    fn carries(&self) -> bool {
        match (self.agent, self.event) {
            ("grok", "SessionStart" | "UserPromptSubmit") => false,
            ("antigravity", event) => event == "PreInvocation",
            ("hermes", "PostToolUse") => self.payload.flag("inject_result"),
            ("opencode" | "hermes", "SessionStart") => {
                self.payload.text("source") == Some("compact")
            }
            (
                _,
                "SessionStart" | "UserPromptSubmit" | "PreInvocation" | "PostToolUse"
                | "PostToolUseFailure",
            ) => true,
            _ => false,
        }
    }

    /// The text was printed, or there was none. A text that nobody got comes with the next event.
    pub(super) fn said(&self, printed: bool) {
        let all = std::mem::take(&mut *self.saying.pieces.borrow_mut());
        let opening = self.saying.opening.borrow_mut().take();
        if !printed {
            self.with_state(|state| {
                if opening.is_some() {
                    // It is asked for again, with both parts.
                    state.v2.held.clear();
                } else {
                    state.v2.held.splice(0..0, all);
                }
            });
            return;
        }
        if opening.is_some() {
            self.with_state(|state| state.v2.opened = Some(now_seconds()));
        }
        drop(opening);
        let warned = all.iter().flat_map(|piece| &piece.done.shown);
        let warned: Vec<(&str, &str)> = warned
            .filter_map(|shown| Some((shown.code.as_str(), shown.command.as_deref()?)))
            .collect();
        if !warned.is_empty() {
            self.with_state(|state| {
                for (code, command) in &warned {
                    state.v2.ran.warned(code, command);
                }
            });
        }
        let at = self.here().at.header();
        for piece in all {
            if !budget::fits(LATE_CALL_MIN) {
                break;
            }
            let path = format!("{RECALL}/done");
            let (reply, _, _) = self
                .client_v2()
                .post_from(&path, &json!(piece.done), Some(&at));
            let heard: Heard = reply
                .ok()
                .and_then(|reply| serde_json::from_value(reply).ok())
                .unwrap_or_default();
            if heard != Heard::default() {
                self.with_state(|state| state.v2.ran.heard(&heard));
            }
        }
        let job = std::mem::take(&mut self.saying.tester.borrow_mut().job);
        job.start(&self.config, self.here());
    }
}

/// A report without a text for the agent.
fn ran_piece(ran: Ran) -> Piece {
    Piece {
        text: String::new(),
        done: Done {
            ran: Some(ran),
            ..Done::default()
        },
    }
}

/// A command as the server compares it, hashed: it may hold what nobody should find on the disk.
fn calm(line: &str) -> String {
    let commands = command::commands(line).join("\n");
    sha256_hex(&[&commands])[..16].to_owned()
}

/// Files that a command prints, such as `sed -n 1,80p src/queue.rs`.
fn printed(line: &str) -> Vec<String> {
    let mut files = Vec::new();
    for command in command::commands(line) {
        let mut words = command.split_whitespace();
        if !words.next().is_some_and(|program| PRINT.contains(&program)) {
            continue;
        }
        files.extend(
            words
                .map(|word| word.trim_matches(['"', '\'']))
                .filter(|word| !word.starts_with('-') && word.contains(['.', '/']))
                .map(str::to_owned),
        );
    }
    files
}

/// One line of a file of this project.
fn line_of(top: &Path, cwd: &Path, file: &str, number: usize) -> Option<String> {
    let real = [cwd, top]
        .into_iter()
        .find_map(|folder| folder.join(file).canonicalize().ok())?;
    if !real.starts_with(top) || real.metadata().ok()?.len() > 1024 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(real).ok()?;
    text.lines().nth(number.checked_sub(1)?).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_prints_a_file_names_it() {
        assert_eq!(printed("sed -n 1,80p src/queue.rs"), ["src/queue.rs"]);
        assert_eq!(
            printed("cd web && cat 'a b.txt' README.md | head -5"),
            ["b.txt", "README.md"]
        );
        assert_eq!(printed("npm test -- a.ts"), Vec::<String>::new());
    }
}
