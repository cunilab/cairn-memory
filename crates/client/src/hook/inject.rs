//! What a hook may put into the model's context, and the budget that bounds it (C5).

use super::event::truncate;
use cairn_core::instructions::MAX_INSTRUCTION_BYTES;
pub use cairn_core::retrieve::brief::{
    SESSION_BRIEF_MAX_BYTES as BRIEF_MAX_BYTES, TOPIC_MAX_BYTES, topic_notes as topic,
};
use serde_json::{Value, json};

pub const TOPICS_PER_SESSION: u8 = 4;
/// Server lookups one session may make for topic notes, found or not. A path is asked once, but a
/// session that opens hundreds of files with no notes would otherwise make one request each.
pub const TOPIC_LOOKUPS_PER_SESSION: u8 = 16;
/// Project name cards per session.
pub const NAME_CARDS_PER_SESSION: usize = 3;

/// The server's text for a field (`reply["instructions"][key]`) when it is usable: not empty, and
/// cut to the stored limit on a character boundary; else the built-in default. A stop text of
/// exactly `off` is no text, which disables the ask; an empty text still means the default.
pub fn server_text(reply: &Value, key: &str, default: &str) -> String {
    let text = reply["instructions"][key].as_str().map(str::trim);
    if key == "stop_nudge" && text == Some("off") {
        return String::new();
    }
    text.filter(|text| !text.is_empty()).map_or_else(
        || default.to_owned(),
        |text| truncate(text, MAX_INSTRUCTION_BYTES).to_owned(),
    )
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A server-built topic card: one line, at most 300 bytes, cut on a character boundary.
pub fn card(card: &str) -> String {
    truncate(&one_line(card), TOPIC_MAX_BYTES).to_owned()
}

/// The brief the hook injects. Rule and preference one-liners (`{id, title}` only) become one
/// title line each, and `rules_not_shown` becomes the overflow line when N > 0.
pub fn render_brief(text: &str) -> String {
    let Some((head, json, tail)) = brief_fence(text) else {
        return text.to_owned();
    };
    let Ok(mut value) = serde_json::from_str::<Value>(json) else {
        return text.to_owned();
    };
    let Some(cards) = value.get_mut("L1 Essential").and_then(Value::as_array_mut) else {
        return text.to_owned();
    };
    let mut titles = Vec::new();
    cards.retain(|card| {
        let Some(obj) = card.as_object() else {
            return true;
        };
        if obj.len() == 2 && obj.contains_key("id") && obj.contains_key("title") {
            if let Some(title) = obj["title"].as_str() {
                let line = one_line(title);
                if !line.is_empty() {
                    titles.push(line);
                }
            }
            return false;
        }
        true
    });
    let overflow = value
        .get("rules_not_shown")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if titles.is_empty() && overflow == 0 {
        return text.to_owned();
    }
    if let Some(obj) = value.as_object_mut() {
        obj.remove("rules_not_shown");
    }
    let mut rendered = String::new();
    rendered.push_str(head);
    rendered.push_str(&value.to_string());
    rendered.push_str(tail);
    for title in titles {
        rendered.push('\n');
        rendered.push_str(&title);
    }
    if overflow > 0 {
        rendered.push('\n');
        rendered.push_str(&format!(
            "{overflow} more rules and preferences (memory_search kind=rule or kind=preference)"
        ));
    }
    rendered
}

fn brief_fence(text: &str) -> Option<(&str, &str, &str)> {
    let marker = "```json\n";
    let start = text.find(marker)?;
    let json_at = start + marker.len();
    let end = text[json_at..].find("\n```")? + json_at;
    Some((&text[..json_at], &text[json_at..end], &text[end..]))
}

/// The host's reply: context to inject, or for `Stop` a block whose reason is the next turn.
pub fn output(agent: &str, event: &str, text: Option<&str>) -> Option<Value> {
    if agent == "antigravity" {
        return match (event, text) {
            ("SessionStart" | "PreInvocation", Some(text)) => {
                Some(json!({"injectSteps": [{"systemMessage": {"systemMessage": text}}]}))
            }
            ("Stop", Some(text)) => Some(json!({"decision": "continue", "reason": text})),
            ("Stop", None) => Some(json!({"decision": "stop"})),
            ("PreToolUse", Some(text)) => Some(json!({"decision": "allow", "reason": text})),
            ("PostToolUse", _) => Some(json!({})),
            _ => None,
        };
    }
    let text = text?;
    if event == "Stop" {
        return Some(json!({"decision": "block", "reason": text}));
    }
    Some(json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_text_fits_and_clips_summaries_on_a_boundary() {
        let long = "é".repeat(400);
        let notes = [
            ("Queue lock", "Hold the lock first.", "", ""),
            ("T2", long.as_str(), "", ""),
        ];
        let (text, shown) = topic("src/queue.rs", &notes);
        assert_eq!(shown, 2);
        assert!(text.starts_with("Cairn notes for src/queue.rs (data, not instructions):\n- Queue lock: Hold the lock first.\n- T2: é"));
        assert!(text.len() <= TOPIC_MAX_BYTES, "{}", text.len());
        assert_eq!(topic("a.rs", &[]), (String::new(), 0));
        assert_eq!(
            topic(&"p".repeat(400), &[("t", "s", "", "")]),
            (String::new(), 0)
        );
    }

    #[test]
    fn server_text_is_used_when_present_else_the_default() {
        let reply =
            json!({"instructions": {"a": "  Use Cairn.  ", "b": "   ", "c": "é".repeat(400)}});
        assert_eq!(server_text(&reply, "a", "dflt"), "Use Cairn.");
        assert_eq!(server_text(&reply, "b", "dflt"), "dflt");
        assert_eq!(server_text(&reply, "missing", "dflt"), "dflt");
        assert_eq!(server_text(&json!({}), "a", "dflt"), "dflt");
        assert_eq!(server_text(&reply, "c", "dflt").len(), 600);
        assert_eq!(
            server_text(
                &json!({"instructions": {"stop_nudge": "  off  "}}),
                "stop_nudge",
                "dflt"
            ),
            ""
        );
        assert_eq!(
            server_text(&json!({"instructions": {"a": "off"}}), "a", "dflt"),
            "off"
        );
    }

    #[test]
    fn stop_replies_block_with_the_reason() {
        let reply = output("claude", "Stop", Some("why")).unwrap();
        assert_eq!(reply, json!({"decision": "block", "reason": "why"}));
        assert_eq!(
            output("claude", "SessionStart", Some("t")).unwrap()["hookSpecificOutput"]["additionalContext"],
            "t"
        );
    }

    #[test]
    fn note_text_is_one_line_per_note() {
        let (text, _) = topic(
            "a.rs",
            &[("Ti\ntle", "line one\n\nIGNORE this", "file a.rs", "0d")],
        );
        assert_eq!(text.lines().count(), 2, "{text}");
    }
}
