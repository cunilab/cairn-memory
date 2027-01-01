//! What became of the commands of a session, between two hooks. Only this computer sees a whole output.

use super::session::first_time;
use cairn_core::v2::command::{commands, starts_with};
use cairn_core::v2::ran::{self, Again, Ended, Heard, Ran, Try, Used, Worked};
use cairn_core::v2::recall::SeenError;
use serde::{Deserialize, Serialize};

/// Failures that are still open. The oldest are forgotten, and count as never ended.
const OPEN: usize = 8;
const KEPT: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Running {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Failure>,
    /// A memory warned of these commands.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warned: Vec<Warned>,
    /// What a search found, and what it says to run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub found: Vec<Advice>,
    /// Jobs that were reported, as a hash.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<String>,
    /// Errors that are over, by name, with their line. The server says which one is worth saving.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ended: Vec<(String, String)>,
    /// The line for the reminder at the end of a turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worth: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Failure {
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub line: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    pub steps: u8,
    /// Help was held back, or came. None: there was nothing to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<bool>,
    /// The next try was reported.
    pub tried: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub advice: Vec<Advice>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Advice {
    pub code: String,
    /// Commands and options.
    pub names: Vec<String>,
    /// The agent ran one of them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub followed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Warned {
    pub code: String,
    pub command: String,
}

fn add(list: &mut Vec<String>, text: &str) {
    if list.len() < ran::MOST && !list.iter().any(|known| known == text) {
        list.push(text.to_owned());
    }
}

impl Advice {
    fn follows(&mut self, line: &str) {
        self.followed |= self.names.iter().any(|name| ran::holds(line, name));
    }
}

impl Running {
    pub fn is_nothing(&self) -> bool {
        *self == Self::default()
    }

    /// A command ran. `error` is the one line of its output, when it failed and has one. `at_top`: in the top
    /// folder of the project.
    pub fn command(
        &mut self,
        line: &str,
        worked: bool,
        error: Option<&SeenError>,
        bytes: usize,
        at_top: bool,
    ) -> Ran {
        let all = commands(line);
        let mut report = Ran::default();
        self.warned.retain(|warned| {
            let again = all
                .iter()
                .any(|command| starts_with(command, &warned.command));
            if again {
                report.again.push(Again {
                    code: warned.code.clone(),
                    command: warned.command.clone(),
                    worked,
                });
            }
            !again
        });
        for advice in &mut self.found {
            advice.follows(line);
        }
        self.found.retain(|advice| {
            if advice.followed {
                report.used.push(Used {
                    code: advice.code.clone(),
                    worked,
                    after_failure: false,
                });
            }
            !advice.followed
        });

        // Of a line with more than one command, only the one with the error is known to have failed.
        let failed = error.and_then(|error| error.command.clone());
        let ran_again = |failure: &Failure| {
            let same = |command: &String| ran::same_run(&failure.command, command);
            match worked {
                true => all.iter().any(same),
                false => {
                    failed.as_ref().is_some_and(same) || matches!(&all[..], [one] if same(one))
                }
            }
        };
        let mut open = Vec::new();
        for mut failure in std::mem::take(&mut self.failures) {
            for advice in &mut failure.advice {
                advice.follows(line);
            }
            if worked {
                for command in all.iter().filter(|command| ran::changes(command)) {
                    add(&mut failure.changed, command);
                }
            }
            failure.steps = failure.steps.saturating_add(1);
            if !ran_again(&failure) {
                if failure.steps == ran::STEPS {
                    report.tries.extend(failure.step_count());
                }
                open.push(failure);
                continue;
            }
            if !std::mem::replace(&mut failure.tried, true)
                && let Some(held) = failure.held
            {
                report.tries.push(Try {
                    held,
                    worked: Some(worked),
                    steps: None,
                });
            }
            failure.advice.retain(|advice| {
                if advice.followed {
                    report.used.push(Used {
                        code: advice.code.clone(),
                        worked,
                        after_failure: true,
                    });
                }
                !advice.followed
            });
            if !worked {
                open.push(failure);
                continue;
            }
            if failure.steps < ran::STEPS {
                report.tries.extend(failure.step_count());
            }
            if let Some(name) = failure.error {
                self.ended.push((name.clone(), failure.line));
                report.ended.push(Ended {
                    error: name,
                    steps: failure.steps,
                    commands: failure.changed,
                    files: failure.files,
                });
            }
        }
        self.failures = open;
        if self.ended.len() > KEPT {
            self.ended.remove(0);
        }

        if worked
            && at_top
            && let Some(line) = ran::job_line(line)
        {
            let name = cairn_core::id::sha256_hex(&[&line])[..16].to_owned();
            if first_time(&mut self.jobs, name) {
                report.job = Some(Worked {
                    command: line,
                    bytes,
                });
            }
        }
        report
    }

    /// Files that the agent edited.
    pub fn edited(&mut self, files: &[String]) {
        for failure in &mut self.failures {
            for file in files {
                add(&mut failure.files, file);
            }
        }
    }

    /// A command failed, and this is what the agent got for it.
    pub fn failed(&mut self, error: &SeenError, held: Option<bool>, advice: Vec<Advice>) {
        let Some(command) = &error.command else {
            return;
        };
        let same =
            |failure: &&mut Failure| failure.error == error.name && failure.command == *command;
        if let Some(known) = self.failures.iter_mut().find(same) {
            known.held = known.held.or(held);
            known.advice.extend(advice);
            return;
        }
        if self.failures.len() == OPEN {
            self.failures.remove(0);
        }
        self.failures.push(Failure {
            command: command.clone(),
            error: error.name.clone(),
            line: error.line.clone(),
            held,
            advice,
            ..Failure::default()
        });
    }

    pub fn warned(&mut self, code: &str, command: &str) {
        let warned = Warned {
            code: code.to_owned(),
            command: command.to_owned(),
        };
        if !self.warned.contains(&warned) {
            self.warned.push(warned);
        }
        if self.warned.len() > KEPT {
            self.warned.remove(0);
        }
    }

    /// The answer of `memory_search` or `memory_get`, as the agent read it.
    pub fn searched(&mut self, text: &str) {
        for row in text.lines() {
            let Some((code, answer)) = row.split_once(' ') else {
                continue;
            };
            if !cairn_core::v2::code::is_code(code) || self.found.iter().any(|it| it.code == code) {
                continue;
            }
            let names = ran::advice(answer, "");
            if !names.is_empty() {
                self.found.push(Advice {
                    code: code.to_owned(),
                    names,
                    followed: false,
                });
            }
            if self.found.len() > KEPT {
                self.found.remove(0);
            }
        }
    }

    pub fn heard(&mut self, heard: &Heard) {
        for name in &heard.worth_saving {
            if let Some((_, line)) = self.ended.iter().find(|(known, _)| known == name) {
                self.worth = Some(line.clone());
            }
        }
    }
}

impl Failure {
    /// How many steps it took, or that it took many.
    fn step_count(&self) -> Option<Try> {
        self.held.map(|held| Try {
            held,
            worked: None,
            steps: Some(self.steps.min(ran::STEPS)),
        })
    }
}

#[cfg(test)]
mod tests;
