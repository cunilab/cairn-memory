//! Cuts a system-made note to the size limits of a save. A long session gets past each list's
//! own limit and still past the limit of all fields together; without this its save is refused.

use crate::capture::redact_sensitive_content;
use crate::memory::validate::{
    DETAIL_MAX, FIELD_TEXT_MAX, FIELDS_MAX_BYTES, LIST_ITEM_MAX, LIST_MAX_ITEMS, REASON_MAX,
    validate_fields,
};
use crate::memory::{Fields, SaveInput};
use serde_json::{Map, Value};

/// Whether `prepare_save` accepts the sizes, measured after its redaction.
pub(super) fn fits(input: &SaveInput) -> bool {
    redact_sensitive_content(input.reason.trim())
        .chars()
        .count()
        <= REASON_MAX
        && input
            .detail
            .as_deref()
            .is_none_or(|detail| redact_sensitive_content(detail).chars().count() <= DETAIL_MAX)
        && Fields::parse(input.kind, input.fields.clone())
            .is_ok_and(|fields| validate_fields(&fields.map_text(redact_sensitive_content)).is_ok())
}

/// Cuts what is too long. An input that fits is not touched, so its identity stays the same.
pub(super) fn fit(input: &mut SaveInput) {
    if fits(input) {
        return;
    }
    input.reason = fit_text(&input.reason, REASON_MAX, usize::MAX);
    input.detail = input
        .detail
        .take()
        .map(|detail| fit_text(&detail, DETAIL_MAX, usize::MAX));
    if let Some(Value::Object(fields)) = &mut input.fields {
        fit_object(fields);
    }
}

/// `fit` for fields that grew after they were prepared.
pub fn fit_fields(fields: &mut Fields) {
    if validate_fields(fields).is_ok() {
        return;
    }
    let mut value = fields.to_json();
    if let Value::Object(map) = &mut value {
        fit_object(map);
    }
    if let Ok(cut) = Fields::parse(fields.kind(), Some(value)) {
        *fields = cut;
    }
}

/// Keeps something of every text and list. A list keeps whole entries from its front, one list
/// after another in turns, while all fields stay within `FIELDS_MAX_BYTES`. Only a text or a
/// first entry is ever cut inside, when even those do not fit together. An object stays as it is.
fn fit_object(map: &mut Map<String, Value>) {
    let mut texts: Vec<(String, bool, Vec<String>)> = Vec::new();
    for (key, value) in map.iter() {
        let (is_list, entries) = match value {
            Value::String(text) => (false, vec![fit_text(text, FIELD_TEXT_MAX, usize::MAX)]),
            Value::Array(items) => (
                true,
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .take(LIST_MAX_ITEMS)
                    .map(|item| fit_text(item, LIST_ITEM_MAX, usize::MAX))
                    .collect(),
            ),
            _ => continue,
        };
        texts.push((key.clone(), is_list, entries));
    }
    texts.sort_by_key(|(key, ..)| !matches!(key.as_str(), "next_steps" | "open_questions"));
    for (key, ..) in &texts {
        map.remove(key);
    }
    texts.retain(|(.., entries)| !entries.is_empty());

    // The room left for the first entries once every key is written.
    let mut skeleton = map.clone();
    for (key, is_list, _) in &texts {
        let empty = Value::String(String::new());
        let value = if *is_list {
            Value::Array(vec![empty])
        } else {
            empty
        };
        skeleton.insert(key.clone(), value);
    }
    let mut room = (FIELDS_MAX_BYTES + 2 * texts.len()).saturating_sub(object_len(&skeleton));
    // Shortest first, so what a short one does not use goes to the longer ones.
    let mut order: Vec<usize> = (0..texts.len()).collect();
    order.sort_by_key(|&at| json_len(&texts[at].2[0]));
    for (done, &at) in order.iter().enumerate() {
        let (_, is_list, entries) = &mut texts[at];
        let chars = if *is_list {
            LIST_ITEM_MAX
        } else {
            FIELD_TEXT_MAX
        };
        entries[0] = fit_text(&entries[0], chars, room / (order.len() - done));
        room = room.saturating_sub(json_len(&entries[0]));
    }
    for (key, is_list, entries) in &texts {
        let first = Value::String(entries[0].clone());
        let value = if *is_list {
            Value::Array(vec![first])
        } else {
            first
        };
        map.insert(key.clone(), value);
    }

    let mut full = vec![false; texts.len()];
    for turn in 1..LIST_MAX_ITEMS {
        for (at, (key, _, entries)) in texts.iter().enumerate() {
            let Some(entry) = entries.get(turn).filter(|_| !full[at]) else {
                continue;
            };
            if let Some(Value::Array(kept)) = map.get_mut(key) {
                kept.push(Value::String(entry.clone()));
            }
            if object_len(map) > FIELDS_MAX_BYTES {
                if let Some(Value::Array(kept)) = map.get_mut(key) {
                    kept.pop();
                }
                full[at] = true;
            }
        }
    }
}

/// Bytes of the object as `validate_fields` counts them.
fn object_len(map: &Map<String, Value>) -> usize {
    Value::Object(map.clone()).to_string().len()
}

/// Bytes of the text as JSON, with its quotes and escapes.
fn json_len(text: &str) -> usize {
    Value::from(text).to_string().len()
}

/// `text` cut so that, redacted as `prepare_save` redacts it, it is at most `chars` characters
/// and `bytes` bytes of JSON. A cut can leave half of a `[REDACTED]` that redaction writes out
/// again, so the length is taken after redaction.
fn fit_text(text: &str, chars: usize, bytes: usize) -> String {
    let mut keep = chars.min(text.chars().count());
    loop {
        let cut: String = text.chars().take(keep).collect();
        let out = redact_sensitive_content(&cut);
        // A character is at most six bytes of JSON, so a sixth of the extra bytes is a safe step.
        // Where redaction rewrites the end of the cut, the result can be shorter than it had to be.
        let over = out
            .chars()
            .count()
            .saturating_sub(chars)
            .max(json_len(&out).saturating_sub(bytes).div_ceil(6));
        if over == 0 || keep == 0 {
            return out;
        }
        keep = keep.saturating_sub(over);
    }
}

#[cfg(test)]
mod tests;
