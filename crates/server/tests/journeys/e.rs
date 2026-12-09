//! Batch E journeys: title and summary caps, and the search card ellipsis.

use super::common::App;
use super::require_db;
use cairn_core::memory::validate::{SUMMARY_MAX, TITLE_MAX, TITLE_SUGGESTED};
use serde_json::json;

fn fact(title: &str, summary: &str) -> serde_json::Value {
    json!({
        "kind": "fact",
        "scope": "personal",
        "title": title,
        "summary": summary,
        "reason": "The journey checks the character cap."
    })
}

/// D13-BOUND-7. A 200-scalar RTL title is stored intact. 201 is refused.
#[tokio::test]
async fn d13_bound_7_rtl_title_cap_is_two_hundred_scalars() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("bound7").await;
    let device = app.device(&admin, "laptop").await;
    let ok_title: String = "\u{0627}".repeat(TITLE_MAX);
    assert_eq!(ok_title.chars().count(), 200);
    let id = app
        .save(
            &device,
            fact(&ok_title, "The RTL title is two hundred scalars."),
        )
        .await;
    let got = app.post("get", json!({"ids": [id]}), &device).await;
    assert_eq!(got["memories"][0]["title"], ok_title, "{got}");
    let too_long: String = "\u{0627}".repeat(TITLE_MAX + 1);
    let (status, body) = app
        .send(
            "POST",
            "remember",
            fact(&too_long, "The RTL title is one scalar over the cap."),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("201"), "{body}");
    app.finish().await;
}

/// D13-BOUND-8. A 1000-emoji summary round-trips. 1001 is refused by character count.
#[tokio::test]
async fn d13_bound_8_emoji_summary_cap_is_one_thousand() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("bound8").await;
    let device = app.device(&admin, "laptop").await;
    let ok_summary: String = "\u{1F600}".repeat(SUMMARY_MAX);
    assert_eq!(ok_summary.chars().count(), 1000);
    let id = app
        .save(&device, fact("Emoji summary cap", &ok_summary))
        .await;
    let got = app
        .post("get", json!({"ids": [id], "detail": true}), &device)
        .await;
    assert_eq!(got["memories"][0]["summary"], ok_summary, "length mismatch");
    let too_long: String = "\u{1F600}".repeat(SUMMARY_MAX + 1);
    let (status, body) = app
        .send(
            "POST",
            "remember",
            fact("Emoji summary over", &too_long),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("1001"), "{body}");
    app.finish().await;
}

/// D13-BOUND-10. A long unbroken multibyte title is ellipsized on the card and full on get.
#[tokio::test]
async fn d13_bound_10_unbroken_title_is_ellipsized_on_the_card() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("bound10").await;
    let device = app.device(&admin, "laptop").await;
    let title: String = "é".repeat(TITLE_MAX);
    assert!(!title.chars().any(char::is_whitespace));
    let id = app
        .save(
            &device,
            fact(&title, "zqxvort unbroken title holder for the card."),
        )
        .await;
    let found = app
        .post("search", json!({"query": "zqxvort unbroken"}), &device)
        .await;
    let card = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("{found}"));
    let shown = card["title"].as_str().unwrap();
    assert!(shown.ends_with('\u{2026}'), "{shown}");
    assert!(shown.chars().count() <= TITLE_SUGGESTED, "{shown}");
    let got = app.post("get", json!({"ids": [id]}), &device).await;
    assert_eq!(got["memories"][0]["title"], title, "{got}");
    app.finish().await;
}
