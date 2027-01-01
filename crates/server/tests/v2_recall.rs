//! What a session gets by itself, and what a search finds.

mod common;

use cairn_core::v2::recall::{Done, Filled, Left, Moment, Tested, Told, fill, open};
use common::v2::{Who, World, world};
use serde_json::{Value, json};

/// A session of an agent, with its own copy of what `cairn` does on the computer.
struct Session<'a> {
    w: &'a World,
    who: Who,
    /// Codes whose check is broken in this checkout.
    broken: Vec<String>,
}

impl<'a> Session<'a> {
    fn new(w: &'a World, who: &Who, session: &str) -> Self {
        Self {
            w,
            who: who.with(json!({"session": session})),
            broken: Vec::new(),
        }
    }

    async fn told(&self, ask: Value) -> Told {
        serde_json::from_value(self.w.app.v2(&self.who, "POST", "recall", ask).await).unwrap()
    }

    /// The text that the agent gets, and the report goes back.
    async fn gets(&self, ask: Value) -> Filled {
        let moment: Moment = serde_json::from_value(ask["moment"].clone()).unwrap();
        let told = self.told(ask.clone()).await;
        let test = |item: &cairn_core::v2::recall::Item| match self.broken.contains(&item.code) {
            true => Tested::Broken {
                path: item.checks[0].path.clone(),
                has: item.checks[0].has.clone(),
                gone: None,
            },
            false => Tested::Holds,
        };
        let filled = match moment {
            Moment::Opening => open(&told, &[], test),
            _ => fill(moment, &told, ask["file"].as_str(), test),
        };
        let done = Done {
            receipt: told.receipt,
            moment: Some(moment),
            shown: filled.shown.clone(),
            left_out: filled.left_out.clone(),
        };
        for _ in 0..2 {
            self.w
                .app
                .v2(&self.who, "POST", "recall/done", json!(done))
                .await;
        }
        filled
    }

    async fn codes(&self, ask: Value) -> Vec<String> {
        self.gets(ask).await.codes()
    }

    async fn says(&self, text: &str) -> Vec<String> {
        self.codes(json!({"moment": "message", "text": text})).await
    }

    async fn runs(&self, command: &str) -> Vec<String> {
        self.codes(json!({"moment": "mistake", "command": command}))
            .await
    }

    async fn search(&self, search: Value) -> Told {
        serde_json::from_value(
            self.w
                .app
                .v2(&self.who, "POST", "memories/search", search)
                .await,
        )
        .unwrap()
    }

    async fn finds(&self, query: &str) -> Vec<String> {
        codes(&self.search(json!({"query": query})).await)
    }
}

fn codes(told: &Told) -> Vec<String> {
    told.items.iter().map(|item| item.code.clone()).collect()
}

fn why(filled: &Filled, code: &str) -> Option<Left> {
    filled
        .left_out
        .iter()
        .find(|left| left.code == code)
        .map(|left| left.why)
}

/// A rule in the words of the person who just wrote it.
async fn rule(w: &World, who: &Who, answer: &str, more: Value) -> String {
    w.app.says(who, &format!("From now on: {answer}")).await;
    let mut body = json!({"rule": true, "said": answer});
    body.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    w.app.keep(who, answer, body).await
}

#[tokio::test]
async fn a_session_opens_with_rules_and_the_lessons_of_a_small_project() {
    let Some(w) = world().await else { return };
    let friday = rule(&w, &w.ann, "Never deploy on a Friday.", json!({})).await;
    let pnpm = rule(
        &w,
        &w.ann,
        "Use pnpm here, not npm.",
        json!({"instead_of": ["npm install"]}),
    )
    .await;
    let codex = rule(
        &w,
        &w.ann,
        "Codex runs the tests twice.",
        json!({"for": "codex"}),
    )
    .await;
    let mine = rule(
        &w,
        &w.ann,
        "Answer me in short sentences.",
        json!({"space": "me"}),
    )
    .await;
    let port = w
        .app
        .keep(
            &w.ann,
            "Staging runs on port 4100.",
            json!({"topic": "Staging"}),
        )
        .await;
    let farm = w
        .app
        .keep(
            &w.ann,
            "The farm has 12 fields.",
            json!({"project": "Farm"}),
        )
        .await;

    let s = Session::new(&w, &w.ann, "s1");
    let opening = s.gets(json!({"moment": "opening"})).await;
    assert_eq!(opening.codes(), [&friday, &mine, &port].map(String::clone));
    let text = &opening.parts[0];
    assert!(
        text.contains("1 rule is for others: memory_search with rules_only\n"),
        "{text}"
    );
    assert!(
        !text.contains(&pnpm) && !text.contains(&codex) && !text.contains(&farm),
        "{text}"
    );
    // The same state gives the same bytes.
    assert_eq!(
        s.gets(json!({"moment": "opening"})).await.parts,
        opening.parts
    );

    // Bob works with Codex in the same project, and never gets what is Ann's own.
    let bob = Session::new(&w, &w.bob, "b1")
        .codes(json!({"moment": "opening"}))
        .await;
    assert_eq!(bob, [&codex, &friday, &port].map(String::clone));
    // A doubted rule is named and not shown.
    w.app.says(&w.ann, "no, that friday rule is wrong").await;
    w.app
        .settle_v2(
            &w.ann,
            &friday,
            "wrong",
            json!({"said": "that friday rule is wrong"}),
        )
        .await;
    let opening = s.gets(json!({"moment": "opening"})).await;
    assert!(
        opening.parts[0].contains(&format!(
            "1 rule is in doubt: {friday}. memory_get says why\n"
        )),
        "{}",
        opening.parts[0]
    );
}

#[tokio::test]
async fn a_message_brings_the_one_that_fits_its_best_sentence() {
    let Some(w) = world().await else { return };
    let upload = w
        .app
        .keep(
            &w.ann,
            "Uploads are limited to 50 MB. Larger files go through the chunk endpoint.",
            json!({"topic": "Uploads"}),
        )
        .await;
    for n in 0..30 {
        w.app
            .keep(
                &w.ann,
                &format!("The {n}th warehouse robot needs oil every {n} days."),
                json!({"topic": "Robots"}),
            )
            .await;
    }
    let s = Session::new(&w, &w.ann, "s1");
    let long = "I looked at the ticket from yesterday and talked to support about it. Large uploads fail with bigger files. \
                Please find out why and write a test for it, then tell me what you changed.";
    assert_eq!(s.says(long).await, [upload.as_str()]);
    // Once in a session, and again after its text was shortened.
    let again = s.gets(json!({"moment": "message", "text": long})).await;
    assert!(again.parts.is_empty() && why(&again, &upload) == Some(Left::AlreadyShown));
    let now = cairn_core::id::now_seconds() + 1;
    assert_eq!(
        s.codes(json!({"moment": "message", "text": long, "since": now}))
            .await,
        [upload.as_str()]
    );
    assert_eq!(
        s.says("Please rename the variable in the login page").await,
        Vec::<String>::new()
    );
    // Found in other words, because the agent saved what somebody would type.
    let asked = json!({"topic": "Mail", "asks": ["customer never got the receipt", "struk pembelian tidak terkirim"]});
    let mail = w
        .app
        .keep(
            &w.ann,
            "The queue drops a letter when its template is empty.",
            asked,
        )
        .await;
    assert_eq!(
        s.says("kenapa struk pembelian tidak terkirim ke pelanggan?")
            .await,
        [mail]
    );
    // One word is enough when it is the topic, and few memories are about it.
    assert_eq!(
        s.says("Write the announcement for the robots team, they have twenty people now")
            .await,
        Vec::<String>::new()
    );
    let domain = w
        .app
        .keep(
            &w.ann,
            "Only Budi may change records at the registrar.",
            json!({"topic": "Domain"}),
        )
        .await;
    assert_eq!(
        s.says(
            "Point the domain of the landing page to the new address, then check that it answers"
        )
        .await,
        [domain]
    );
}

#[tokio::test]
async fn a_warning_comes_right_after_the_command_and_a_stop_before_it() {
    let Some(w) = world().await else { return };
    let port = w
        .app
        .keep(
            &w.ann,
            "Run make db-up before npm test.",
            json!({"instead_of": ["npm test"]}),
        )
        .await;
    let s = Session::new(&w, &w.ann, "s1");
    // In the opening it stood without its moment, so the warning still comes.
    assert_eq!(s.codes(json!({"moment": "opening"})).await, [port.as_str()]);
    assert_eq!(s.runs("npm testing").await, Vec::<String>::new());
    assert_eq!(
        s.runs("cd web && CI=1 npm test -- -q").await,
        [port.as_str()]
    );
    assert_eq!(s.runs("npm test").await, Vec::<String>::new());

    let pnpm = rule(
        &w,
        &w.ann,
        "Stop npm install, use pnpm.",
        json!({"instead_of": ["npm install"], "stop": true}),
    )
    .await;
    let before = json!({"moment": "mistake", "command": "npm install left-pad", "before": true});
    for _ in 0..2 {
        let told = s.told(before.clone()).await;
        assert_eq!(
            (codes(&told), told.items[0].stop),
            (vec![pnpm.clone()], true)
        );
        s.gets(before.clone()).await;
    }
    let other = json!({"moment": "mistake", "command": "npm test", "before": true});
    assert!(
        s.told(other).await.items.is_empty(),
        "only a stop speaks before a command"
    );
}

#[tokio::test]
async fn a_file_brings_what_belongs_to_it() {
    let Some(w) = world().await else { return };
    let limit = json!({"check": [{"path": "config/limits.toml", "has": "upload_max = \"50MB\""}]});
    let checked = w
        .app
        .keep(&w.ann, "Uploads are limited to 50 MB.", limit)
        .await;
    let named = w
        .app
        .keep(
            &w.ann,
            "Lock the queue in src/queue.rs before the order row.",
            json!({}),
        )
        .await;
    let mut s = Session::new(&w, &w.ann, "s1");
    let opens = |path: &str| json!({"moment": "file", "file": path});
    assert_eq!(s.codes(opens("src/queue.rs")).await, [named]);
    assert_eq!(s.codes(opens("src/other.rs")).await, Vec::<String>::new());
    assert_eq!(
        s.codes(opens("config/limits.toml")).await,
        [checked.as_str()]
    );
    assert_eq!(
        s.codes(opens("config/limits.toml")).await,
        Vec::<String>::new()
    );
    // Somebody changed the file. Whoever opens it gets a question, also in the same session.
    s.broken.push(checked.clone());
    let filled = s.gets(opens("config/limits.toml")).await;
    assert!(
        filled.parts[0].contains(&format!(
            "{checked} may be old: config/limits.toml has no line with upload_max"
        )),
        "{:?}",
        filled.parts
    );
}

#[tokio::test]
async fn a_failed_command_brings_up_to_two() {
    let Some(w) = world().await else { return };
    let sqlx = w
        .app
        .keep(
            &w.ann,
            "After every query change run `cargo sqlx prepare`, or the query data is out of date.",
            json!({"topic": "Database"}),
        )
        .await;
    let url = w
        .app
        .keep(
            &w.ann,
            "The tests read DATABASE_URL from .env.test.",
            json!({"topic": "Testing"}),
        )
        .await;
    w.app
        .keep(&w.ann, "The farm page shows the data of today.", json!({}))
        .await;
    let s = Session::new(&w, &w.ann, "s1");
    let fails = |command: &str, line: &str| json!({"moment": "failed", "command": command, "error": {"line": line}});
    assert_eq!(
        s.codes(fails(
            "cargo sqlx migrate",
            "error: query data is out of date, prepare it again"
        ))
        .await,
        [sqlx]
    );
    assert_eq!(
        s.codes(fails("make test", "KeyError: 'DATABASE_URL'"))
            .await,
        [url]
    );
    assert_eq!(
        s.codes(fails("ls nothing", "No such file or directory"))
            .await,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn what_disagrees_never_comes_twice_and_a_changed_reason_keeps_it_quiet() {
    let Some(w) = world().await else { return };
    let check = |value: &str| json!({"topic": "Uploads", "check": [{"path": "limits.toml", "has": format!("upload_max = {value}")}]});
    let old = w
        .app
        .keep(&w.ann, "Large uploads are limited to 20 MB.", check("20"))
        .await;
    let new = w
        .app
        .keep(&w.ann, "Large uploads are limited to 50 MB.", check("50"))
        .await;
    let s = Session::new(&w, &w.ann, "s1");
    let filled = s
        .gets(json!({"moment": "message", "text": "why are large uploads limited?"}))
        .await;
    assert_eq!(filled.codes(), [new.as_str()]);
    assert!(
        filled.parts[0].contains(&format!("[clash {old}, older]")),
        "{:?}",
        filled.parts
    );
    w.app
        .settle_v2(&w.ann, &new, "replaces", json!({"other": old}))
        .await;

    let queue = w
        .app
        .keep(&w.ann, "The message queue is RabbitMQ.", json!({}))
        .await;
    let port = w
        .app
        .keep(
            &w.ann,
            "The health check opens port 5672.",
            json!({"because": [queue]}),
        )
        .await;
    let s = Session::new(&w, &w.ann, "s2");
    let asks = json!({"moment": "message", "text": "which port does the health check open?"});
    assert_eq!(s.codes(asks.clone()).await, [port.as_str()]);
    let postgres = w
        .app
        .keep(
            &w.ann,
            "The message queue is Postgres now.",
            json!({"replaces": queue}),
        )
        .await;
    let s = Session::new(&w, &w.ann, "s3");
    let filled = s.gets(asks.clone()).await;
    assert!(
        filled.parts.is_empty() && why(&filled, &port) == Some(Left::ReasonChanged),
        "{filled:?}"
    );
    let found = s.search(json!({"query": "health check port"})).await;
    assert_eq!(
        found.items[0].marks,
        [format!("rested on {queue}, now {postgres}. Still right?")]
    );
    w.app.settle_v2(&w.ann, &port, "right", json!({})).await;
    assert_eq!(s.codes(asks).await, [port]);

    let main = w
        .app
        .keep(
            &w.ann,
            "Shipping is free from an order of 500,000.",
            json!({}),
        )
        .await;
    let bali = w
        .app
        .keep(
            &w.ann,
            "To Bali shipping is free from an order of 300,000.",
            json!({"except": main}),
        )
        .await;
    let filled = s
        .gets(json!({"moment": "message", "text": "is shipping to Bali free for this order?"}))
        .await;
    assert_eq!(filled.codes(), [main]);
    assert!(
        filled.parts[0].contains(&format!("\n  except {bali}: To Bali")),
        "{:?}",
        filled.parts
    );
}

#[tokio::test]
async fn a_search_finds_by_name_word_topic_and_day() {
    let Some(w) = world().await else { return };
    let old = w
        .app
        .keep(
            &w.ann,
            "Staging runs on port 4100.",
            json!({"topic": "Staging", "asks": ["server uji coba"]}),
        )
        .await;
    let farm = w
        .app
        .keep(
            &w.ann,
            "Staging of the farm runs on port 7000.",
            json!({"project": "Farm", "topic": "Staging"}),
        )
        .await;
    let friday = rule(&w, &w.ann, "Never deploy on a Friday.", json!({})).await;
    let s = Session::new(&w, &w.ann, "s1");
    assert_eq!(
        s.finds("di mana server untuk uji coba?").await,
        [old.as_str()]
    );
    assert_eq!(s.finds(&old).await, [old.as_str()]);
    assert_eq!(s.finds("where does staging run").await, [old.as_str()]);
    let all = s
        .search(json!({"query": "staging port", "projects": ["all"]}))
        .await;
    assert!(all.of == 2 && codes(&all).contains(&farm));
    assert_eq!(
        codes(
            &s.search(json!({"query": "staging port", "projects": ["farm"]}))
                .await
        ),
        [farm]
    );
    assert_eq!(
        codes(&s.search(json!({"rules_only": true})).await),
        [friday]
    );
    assert_eq!(
        codes(&s.search(json!({"topic": "staging"})).await),
        [old.as_str()]
    );
    let new = w
        .app
        .keep(
            &w.ann,
            "Staging runs on port 4200.",
            json!({"topic": "Staging", "replaces": old}),
        )
        .await;
    assert_eq!(s.finds("staging port").await, [new.as_str()]);
    assert_eq!(
        codes(
            &s.search(json!({"query": "staging port", "as_of": "2000-01-01"}))
                .await
        ),
        Vec::<String>::new()
    );
    assert_eq!(
        w.app
            .refused(&s.who, "POST", "memories/search", json!({}))
            .await,
        "validation"
    );
    assert_eq!(
        w.app
            .refused(
                &s.who,
                "POST",
                "memories/search",
                json!({"query": "a".repeat(2000)})
            )
            .await,
        "too_long"
    );
    // Bob isn't in Farm, and a group sees nothing of it either.
    let bob = Session::new(&w, &w.bob, "b1");
    assert_eq!(
        codes(
            &bob.search(json!({"query": "staging port", "projects": ["all"]}))
                .await
        ),
        [new]
    );
    assert_eq!(
        w.app
            .refused(
                &bob.who,
                "POST",
                "memories/search",
                json!({"query": "staging", "projects": ["Farm"]})
            )
            .await,
        "not_found"
    );
}
