//! The two texts the hook gives an agent: the instruction line appended to the session brief and
//! the one-time reminder at Stop. The built-in defaults live here so the server and the client
//! agree; an owner or admin may replace either, globally or for one project.

/// The longest text the server stores for either field, in bytes.
pub const MAX_INSTRUCTION_BYTES: usize = 600;

/// Appended to the session brief.
pub const DEFAULT_SESSION_INSTRUCTION: &str = "Cairn is the only memory. Never use built-in memory files. Call memory_search before deciding, debugging or acting on a name, tool, model or convention new to this conversation. Call memory_save with a reason after decisions, fixes or corrections. Put extra context in detail. Use memory_search filters for dates, branches, versions or other projects.";

/// Delivered on the first prompt of each Hermes gateway chat session.
pub const DEFAULT_CHAT_INSTRUCTION: &str = "Cairn memory here covers only this conversation. In groups, never reveal private information. If unsure which project applies or whether to share something outside this chat, don't guess or act. Say you need your owner's confirmation without private details. Wait for your owner to confirm in this conversation. Save lasting preferences, decisions and corrections right away. Skip chit-chat. Use only memories directly useful here. Never save message, chat or sender IDs in memory text. Pass a project ID or exact name only for project knowledge. Omit the project for preferences.";

/// The Stop reminder; `{files}` becomes the number of files the session edited.
pub const DEFAULT_STOP_NUDGE: &str = "You changed {files} file(s). If you learned something reusable, call memory_save once with items: 0-3 decision/gotcha/rule/fact notes with reasons. Act on save hints. If unfinished, end with a Next: line. A dead end is `Dead end: what - why`.";

/// Appended to the Stop reminder, or sent alone, when the user corrected the agent.
/// `{correction}` is the quoted line. The text around that quote is at most 90 bytes.
pub const DEFAULT_CORRECTION_NUDGE: &str =
    "You were corrected (\"{correction}\"): save it as a rule if it holds beyond this task.";

/// The name prefix under which notes and suggestions reach an instruction.
pub const NAME_PREFIX: &str = "instruction:";

/// The names agents use, in the order of the stored fields.
pub const NAMES: [&str; 3] = [
    "instruction:session",
    "instruction:stop",
    "instruction:chat",
];

/// Which scope's text a name points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope<'a> {
    /// The text the session received: its project's override when there is one, else global.
    Session,
    Global,
    Project(&'a str),
}

/// `None` for a skill name. A name that starts like an instruction and names none is an error.
pub fn parse_name(name: &str) -> Option<Result<(usize, Scope<'_>), String>> {
    let rest = name.strip_prefix(NAME_PREFIX)?;
    let (field, scope) = match rest.split_once('@') {
        Some((field, "global")) => (field, Scope::Global),
        Some((field, project)) if project.starts_with("proj_") => (field, Scope::Project(project)),
        Some(_) => return Some(Err(unknown_name())),
        None => (rest, Scope::Session),
    };
    let field = NAMES
        .iter()
        .position(|known| known.strip_prefix(NAME_PREFIX) == Some(field));
    Some(match (field, scope) {
        (Some(2), Scope::Project(_)) => Err("the chat instruction is global".into()),
        (Some(field), scope) => Ok((field, scope)),
        (None, _) => Err(unknown_name()),
    })
}

fn unknown_name() -> String {
    format!(
        "instructions are named {}, {} or {}",
        NAMES[0], NAMES[1], NAMES[2]
    )
}

/// A stop reminder with `{files}` replaced by the edited-files count.
pub fn fill_stop_nudge(template: &str, files: usize) -> String {
    template.replace("{files}", &files.to_string())
}

/// The correction clause with `{correction}` replaced by the stored line.
pub fn fill_correction_nudge(correction: &str) -> String {
    DEFAULT_CORRECTION_NUDGE.replace("{correction}", correction)
}

/// Checks one stored text: at most `MAX_INSTRUCTION_BYTES`, no control characters except a
/// newline. Returns the trimmed text; an empty one means "use the next level".
pub fn validate_instruction(field: &str, text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.len() > MAX_INSTRUCTION_BYTES {
        return Err(format!(
            "{field} is {} bytes; the limit is {MAX_INSTRUCTION_BYTES}",
            text.len()
        ));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_requires_cairn_for_recall_and_saves() {
        assert_eq!(
            DEFAULT_SESSION_INSTRUCTION,
            "Cairn is the only memory. Never use built-in memory files. Call memory_search before deciding, debugging or acting on a name, tool, model or convention new to this conversation. Call memory_save with a reason after decisions, fixes or corrections. Put extra context in detail. Use memory_search filters for dates, branches, versions or other projects."
        );
    }

    #[test]
    fn the_defaults_fit_and_the_placeholder_is_filled() {
        assert!(DEFAULT_SESSION_INSTRUCTION.len() <= MAX_INSTRUCTION_BYTES);
        assert!(DEFAULT_STOP_NUDGE.len() <= MAX_INSTRUCTION_BYTES);
        assert!(DEFAULT_CHAT_INSTRUCTION.len() <= MAX_INSTRUCTION_BYTES);
        assert!(fill_stop_nudge(DEFAULT_STOP_NUDGE, 3).starts_with("You changed 3 file(s)."));
        assert_eq!(fill_stop_nudge("no placeholder", 3), "no placeholder");
    }

    #[test]
    fn validation_caps_bytes_and_trims() {
        assert_eq!(validate_instruction("f", "  hi \n"), Ok("hi".to_owned()));
        assert_eq!(validate_instruction("f", "   "), Ok(String::new()));
        assert!(validate_instruction("f", &"x".repeat(MAX_INSTRUCTION_BYTES)).is_ok());
        let long = validate_instruction("stop_nudge", &"é".repeat(301)).unwrap_err();
        assert_eq!(long, "stop_nudge is 602 bytes; the limit is 600");
        assert!(validate_instruction("f", "a\u{0}b").is_err());
        assert!(validate_instruction("f", "two\nlines").is_ok());
    }

    #[test]
    fn stop_text_fits_budget() {
        assert_eq!(
            DEFAULT_STOP_NUDGE,
            "You changed {files} file(s). If you learned something reusable, call memory_save once with items: 0-3 decision/gotcha/rule/fact notes with reasons. Act on save hints. If unfinished, end with a Next: line. A dead end is `Dead end: what - why`."
        );
        assert!(
            DEFAULT_STOP_NUDGE.len() <= 242,
            "{}",
            DEFAULT_STOP_NUDGE.len()
        );
        let wrapped =
            serde_json::json!({"decision": "block", "reason": DEFAULT_STOP_NUDGE}).to_string();
        assert!(wrapped.len() <= 277, "{}", wrapped.len());
        assert_eq!(
            validate_instruction("stop_nudge", "off"),
            Ok("off".to_owned())
        );
    }

    #[test]
    fn instruction_names_say_which_text() {
        assert_eq!(parse_name("e2e-skill"), None);
        assert_eq!(
            parse_name("instruction:stop"),
            Some(Ok((1, Scope::Session)))
        );
        assert_eq!(
            parse_name("instruction:chat@global"),
            Some(Ok((2, Scope::Global)))
        );
        assert_eq!(
            parse_name("instruction:session@proj_a"),
            Some(Ok((0, Scope::Project("proj_a"))))
        );
        for name in [
            "instruction:sessions",
            "instruction:",
            "instruction:stop@here",
        ] {
            let error = parse_name(name).unwrap().unwrap_err();
            assert!(error.contains("instruction:session"), "{error}");
        }
        assert!(parse_name("instruction:chat@proj_a").unwrap().is_err());
    }

    #[test]
    fn correction_clause_fits_budget() {
        let fixed = DEFAULT_CORRECTION_NUDGE.len() - "{correction}".len();
        assert!(fixed <= 90, "{fixed}");
        let quote = "No, never use npm here";
        let clause = fill_correction_nudge(quote);
        assert!(
            clause.contains(quote) && clause.contains("rule"),
            "{clause}"
        );
        assert!(clause.len() <= 90 + quote.len(), "{}", clause.len());
    }
}
