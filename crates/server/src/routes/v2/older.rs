//! The routes of 0.1 on the memories of 0.2.0, for computers that still have an older `cairn`. Their
//! handlers stay where they were and come here when 0.2.0 is on. Only the 0.2 tables are read and changed.

use super::recall::{TOOL, meaning};
use crate::AppState;
use crate::auth::Caller;
use crate::error::ApiError;
use cairn_core::account::Account;
use cairn_core::capture::{ChatContext, ChatKind, WorkContext};
use cairn_core::memory::{Fields, Kind, Record, Relation, SaveInput, TimelineItem};
use cairn_core::retrieve::pack::Cards;
use cairn_core::v2::older;
use cairn_core::v2::recall::{Ask, Done, Moment, Search, SeenError, ShownNow, Tested, fill};
use cairn_core::v2::reply::Settle;
use cairn_core::v2::{At, Audience, Choice, Origin, Place, PlaceKind, State};
use cairn_store::StoreError;
use cairn_store::v2::{Asker, V2};

/// A program of 0.1 that asks.
pub struct OldAsker {
    v2: V2,
    who: Asker,
}

/// What a save answers: its code, if the words were there already, if it waits, and what to know about it.
pub struct OldSaved {
    pub code: String,
    pub same: bool,
    pub held: bool,
    pub hints: Vec<String>,
}

impl OldAsker {
    /// None without `CAIRN_V2=1`.
    pub async fn new(
        state: &AppState,
        account: &Account,
        device: Option<&str>,
        agent: Option<&str>,
        session: Option<&str>,
        context: &WorkContext,
    ) -> Result<Option<Self>, ApiError> {
        let Some(v2) = state.v2.clone() else {
            return Ok(None);
        };
        // A chat of 0.1 doesn't say who writes, so nobody is the owner of the account there.
        let place = context.chat.as_ref().map(place);
        let project = match &place {
            Some(_) => None,
            None => {
                let store = &state.store;
                store
                    .project_of_work(&account.person_id, context, device)
                    .await?
            }
        };
        let branch = context.branch.clone().filter(|branch| !branch.is_empty());
        let at = At {
            session: session.map(str::to_owned),
            project,
            checkout: context
                .worktree
                .as_ref()
                .map(|folder| format!("{}@{folder}", branch.as_deref().unwrap_or("detached"))),
            branch,
            agent: agent.map(str::to_owned),
            origin: match (&context.origin, context.worker) {
                (None, _) => Origin::Person,
                (_, true) => Origin::Worker,
                _ => Origin::Automation,
            },
            place,
            ..At::default()
        };
        let who = Asker {
            account: account.person_id.clone(),
            device: device.map(str::to_owned),
            app: device.is_none(),
            at,
        };
        Ok(Some(Self {
            who: v2.recognize(who).await?,
            v2,
        }))
    }

    /// The same for a request that has its `Caller`.
    pub async fn of(
        state: &AppState,
        caller: &Caller,
        session: Option<&str>,
        context: &WorkContext,
    ) -> Result<Option<Self>, ApiError> {
        let agent = caller
            .client
            .as_ref()
            .and_then(|client| client.agent.as_deref());
        let device = caller.device_id.as_deref();
        Self::new(state, &caller.account, device, agent, session, context).await
    }

    pub async fn save(mut self, state: &AppState, input: &SaveInput) -> Result<OldSaved, ApiError> {
        let invalid = |error: cairn_core::error::Error| ApiError::invalid(error.to_string());
        let fields = Fields::parse(input.kind, input.fields.clone()).map_err(invalid)?;
        cairn_core::memory::validate::validate_save(input, &fields, false).map_err(invalid)?;
        if input.hold {
            self.who.at.origin = Origin::Automation;
        }
        let save = older::save(input);
        let meaning = meaning(state, std::slice::from_ref(&save.answer), TOOL).await;
        let saved = self.v2.save(&self.who, save, meaning.as_ref()).await?;
        let mut hints = older::hints(input, &saved);
        if let Some(other) = &input.contradicts {
            let pair = settle(Choice::Unsure, Some(other.clone()));
            if let Err(error) = self.v2.settle(&self.who, &saved.code, &pair).await {
                hints.push(format!("It isn't compared with {other}: {error}"));
            }
        }
        Ok(OldSaved {
            same: saved.same,
            held: saved.reason == Some(cairn_core::v2::Reason::Automated),
            hints,
            code: saved.code,
        })
    }

    /// None: it isn't there, or a program of 0.1 doesn't get it any more.
    pub async fn get(
        &self,
        named: &str,
        detail: bool,
        timeline: bool,
    ) -> Result<Option<Record>, ApiError> {
        let memory = match self.v2.get(&self.who, named).await {
            Ok(memory) if older::is_gone(memory.state, memory.reason) => return Ok(None),
            Ok(memory) => memory,
            Err(StoreError::Refused(_)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let codes = [memory.code.clone()];
        let mut records = self.v2.older_records(&self.who, &codes).await?;
        let mut record = older::record(&memory, records.remove(&memory.code).as_ref(), detail);
        if timeline {
            let chain = memory.replaced_by.iter().chain(&memory.replaced);
            record.timeline = chain
                .take(6)
                .map(|near| TimelineItem {
                    id: near.code.clone(),
                    title: older::title(&near.answer),
                    status: if memory.replaced.contains(near) {
                        cairn_core::memory::Status::Superseded
                    } else {
                        cairn_core::memory::Status::Active
                    },
                    relation: Relation::Supersedes,
                })
                .collect();
        }
        Ok(Some(record))
    }

    /// `helpful` and `wrong`. True: it counts after it.
    pub async fn vote(&self, named: &str, helpful: bool) -> Result<bool, ApiError> {
        let choice = match (helpful, self.who.app) {
            (true, _) => Choice::Right,
            _ => Choice::Wrong,
        };
        let settled = self
            .v2
            .settle(&self.who, named, &settle(choice, None))
            .await?;
        Ok(settled
            .memories
            .iter()
            .all(|memory| memory.state != State::Disputed))
    }

    /// Only a person forgets, and a program of 0.1 can't send their words. So it is called wrong, and no
    /// program of 0.1 sees it again.
    pub async fn forget(&self, named: &str) -> Result<(), ApiError> {
        let choice = if self.who.app {
            Choice::Forget
        } else {
            Choice::Wrong
        };
        self.v2
            .settle(&self.who, named, &settle(choice, None))
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search(
        &self,
        state: &AppState,
        query: &str,
        kind: Option<Kind>,
        projects: Vec<String>,
        between: (Option<i64>, Option<i64>),
        limit: usize,
        budget: Option<usize>,
    ) -> Result<Cards, ApiError> {
        let search = Search {
            query: Some(query.to_owned()),
            rules_only: kind == Some(Kind::Rule),
            projects,
            limit: Some(cairn_core::v2::budget::SEARCH_MOST),
            ..Search::default()
        };
        let meaning = meaning(state, &[query.to_owned()], TOOL).await;
        let found = self
            .v2
            .search_older(&self.who, &search, between, meaning.as_ref())
            .await?;
        let cards = older::cards(&found, kind, limit, budget);
        let done = Done {
            receipt: cairn_core::id::new_id("rc"),
            moment: Some(Moment::Search),
            query: Some(query.to_owned()),
            shown: cards
                .results
                .iter()
                .map(|card| ShownNow {
                    code: card.id.clone(),
                    command: None,
                })
                .collect(),
            ..Done::default()
        };
        self.v2.recalled(&self.who, &done).await?;
        Ok(cards)
    }

    /// The opening, in at most `most` bytes.
    pub async fn opening(&self, most: usize) -> Result<String, ApiError> {
        let told = self
            .v2
            .recall(&self.who, &ask(Moment::Opening), None)
            .await?;
        let filled = older::brief(&told, most);
        self.say(Moment::Opening, told.receipt, filled).await
    }

    pub async fn message(
        &self,
        state: &AppState,
        text: &str,
        most: usize,
    ) -> Result<String, ApiError> {
        let parts = cairn_core::v2::recall::parts(text);
        let meaning = meaning(state, &parts, super::recall::HOOK).await;
        let ask = Ask {
            text: Some(text.to_owned()),
            opened: self.v2.began(&self.who).await?,
            ..ask(Moment::Message)
        };
        self.moment(&ask, meaning.as_ref(), most).await
    }

    pub async fn file(&self, path: &str, most: usize) -> Result<String, ApiError> {
        let ask = Ask {
            file: Some(path.to_owned()),
            ..ask(Moment::File)
        };
        self.moment(&ask, None, most).await
    }

    /// After a command. `output` is the end of what a failed one said.
    pub async fn command(
        &self,
        state: &AppState,
        line: &str,
        output: Option<&str>,
        most: usize,
    ) -> Result<String, ApiError> {
        let error = output.filter(|output| !output.trim().is_empty());
        let error = error
            .and_then(|output| cairn_core::v2::error::seen(line, output, |_, _| None))
            // Its name needs the files of the computer, so this error isn't counted.
            .map(|seen| SeenError {
                name: None,
                command: None,
                ..seen
            });
        let texts: Vec<String> = error.iter().map(|error| error.line.clone()).collect();
        let meaning = meaning(state, &texts, super::recall::HOOK).await;
        let ask = Ask {
            command: Some(line.to_owned()),
            error,
            ..ask(if output.is_some() {
                Moment::Failed
            } else {
                Moment::Mistake
            })
        };
        self.moment(&ask, meaning.as_ref(), most).await
    }

    async fn moment(
        &self,
        ask: &Ask,
        meaning: Option<&cairn_store::v2::Meaning>,
        most: usize,
    ) -> Result<String, ApiError> {
        /// The first and the last line.
        const FRAME: usize = 48;
        let mut told = self.v2.recall(&self.who, ask, meaning).await?;
        told.room = told.room.min(most.saturating_sub(FRAME));
        let filled = loop {
            // 0.1 doesn't test checks, and says so.
            let filled = fill(ask.moment, &told, ask.file.as_deref(), |item| {
                if item.checks.is_empty() {
                    Tested::Holds
                } else {
                    Tested::Unknown
                }
            });
            // A longer text is thrown away by the older program. So the last thing goes first.
            if filled.parts.iter().map(String::len).sum::<usize>() <= most
                || (told.lines.pop().is_none() && told.items.pop().is_none())
            {
                break filled;
            }
        };
        self.say(ask.moment, told.receipt, filled).await
    }

    async fn say(
        &self,
        moment: Moment,
        receipt: String,
        filled: cairn_core::v2::recall::Filled,
    ) -> Result<String, ApiError> {
        let done = Done {
            receipt,
            moment: Some(moment),
            shown: filled.shown,
            left_out: filled.left_out,
            ..Done::default()
        };
        self.v2.recalled(&self.who, &done).await?;
        Ok(filled.parts.concat())
    }
}

fn ask(moment: Moment) -> Ask {
    Ask {
        moment,
        text: None,
        command: None,
        before: false,
        file: None,
        error: None,
        since: None,
        opened: None,
    }
}

fn settle(choice: Choice, other: Option<String>) -> Settle {
    Settle {
        choice,
        other,
        said: None,
        check: Vec::new(),
        except: None,
        for_role: None,
        held_commit: None,
    }
}

fn place(chat: &ChatContext) -> Place {
    Place {
        kind: PlaceKind::Chat,
        id: chat.chat_id_hash.as_str().to_owned(),
        speaker: None,
        owner: false,
        audience: match chat.kind {
            ChatKind::Dm => Audience::One,
            ChatKind::Group => Audience::Many,
        },
    }
}
