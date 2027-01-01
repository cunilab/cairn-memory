//! You, a worker or a script. `cairn` says what the harness tells it. What only the server can see is a
//! first message that is a template.

mod common;

use common::v2::world;
use serde_json::json;

const TEMPLATE: &str =
    "You are worker number seven of the build crew. Follow the plan below and report at the end.";

#[tokio::test]
async fn a_changed_template_is_a_worker_from_the_fourth_session_on() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let rule = json!({"answer": "Report at the end.", "topic": "Reports", "rule": true, "said": "report at the end"});
    for n in 1..=5 {
        let session = ann.with(json!({"session": format!("crew-{n}")}));
        app.says(&session, &format!("{TEMPLATE}\nTask {n}: fix the tests"))
            .await;
        // The first three can't be told from a person. Their rule is the same memory.
        let (status, reply) = app
            .v2_send(&session, "POST", "memories", rule.clone())
            .await;
        match n {
            1..=3 => assert_eq!(status, 200, "{n}: {reply}"),
            _ => assert_eq!(reply["code"], "said_not_found", "{n}: {reply}"),
        }
        let lesson = app
            .keep(
                &session,
                &format!("Lesson number {n} of the crew."),
                json!({}),
            )
            .await;
        assert_eq!(
            app.state(ann, &lesson).await,
            "current",
            "what it learns counts"
        );
    }
    w.app.finish().await;
}

#[tokio::test]
async fn short_messages_and_other_people_make_nobody_a_worker() {
    let Some(w) = world().await else { return };
    let (app, ann, bob) = (&w.app, &w.ann, &w.bob);
    for n in 1..=5 {
        let session = ann.with(json!({"session": format!("s-{n}")}));
        app.says(&session, "go on with the work please").await;
        let rule = json!({"answer": format!("Rule {n}."), "topic": "Rules", "rule": true, "said": "go on with the work"});
        app.v2(&session, "POST", "memories", rule).await;
        app.says(&ann.with(json!({"session": format!("t-{n}")})), TEMPLATE)
            .await;
    }
    let first = bob.with(json!({"session": "bob-9"}));
    app.says(&first, TEMPLATE).await;
    let rule = json!({"answer": "Follow the plan.", "topic": "Rules", "rule": true, "said": "follow the plan"});
    app.v2(&first, "POST", "memories", rule.clone()).await;
    // Only the first message counts, and a later one doesn't change who speaks.
    let late = ann.with(json!({"session": "s-9"}));
    app.says(&late, "Please look at the plan that I paste now")
        .await;
    app.says(&late, TEMPLATE).await;
    app.v2(&late, "POST", "memories", rule).await;
    w.app.finish().await;
}

#[tokio::test]
async fn words_at_the_end_of_a_long_message_are_found() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let rule = |answer: &str, said: &str| json!({"answer": answer, "topic": "Rules", "rule": true, "said": said});
    app.says(
        ann,
        &format!("{} always squash the commits", "words ".repeat(1_200)),
    )
    .await;
    app.v2(
        ann,
        "POST",
        "memories",
        rule("Squash commits.", "always squash the commits"),
    )
    .await;
    app.says(
        ann,
        &format!("{} never rebase main", "words ".repeat(1_500)),
    )
    .await;
    let over = rule("Never rebase main.", "never rebase main");
    assert_eq!(
        app.refused(ann, "POST", "memories", over).await,
        "said_not_found",
        "over 8 KB"
    );
    // A secret in the message is compared after it was taken out, on both sides.
    app.says(
        ann,
        "log in with password=hunter2hunter2 before each deploy",
    )
    .await;
    app.v2(
        ann,
        "POST",
        "memories",
        rule(
            "Log in first.",
            "log in with password=hunter2hunter2 before each deploy",
        ),
    )
    .await;
    w.app.finish().await;
}
