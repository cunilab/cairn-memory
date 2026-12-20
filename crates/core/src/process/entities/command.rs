use super::{COMMAND_PROGRAMS, is_bare_file, looks_like_path, normalize_path};
use crate::capture::redact_sensitive_content;

/// Read argv from the first simple shell command. Only unquoted shell separators end it.
fn argv(command: &str) -> Option<Vec<String>> {
    let mut quote = None;
    let mut escaped = false;
    let mut end = command.len();
    for (offset, ch) in command.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if matches!(ch, '|' | '&' | ';' | '<' | '>' | '\n') {
            end = offset;
            break;
        } else if matches!(ch, '(' | ')' | '`') {
            return None;
        }
    }
    shlex::split(&command[..end]).filter(|words| !words.is_empty())
}

fn assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(key, _)| {
        key.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
            && key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    })
}

fn unwrap_command(mut words: &[String]) -> &[String] {
    while let Some(exe) = words.first().map(String::as_str) {
        match exe {
            "sudo" => words = &words[1..],
            "env" => {
                let assignments = words[1..]
                    .iter()
                    .take_while(|word| assignment(word))
                    .count();
                words = &words[1 + assignments..];
            }
            "caffeinate" if words.get(1).is_some_and(|word| word == "-i") => words = &words[2..],
            _ => break,
        }
        if words.first().is_some_and(|word| word == "--") {
            words = &words[1..];
        }
        if words.first().is_some_and(|word| word.starts_with('-')) {
            return &[];
        }
    }
    words
}

fn join(words: &[String]) -> Option<String> {
    shlex::try_join(words.iter().map(String::as_str))
        .ok()
        .filter(|command| !command.is_empty() && redact_sensitive_content(command) == *command)
}

/// Quote normalized argv for entity storage or command recall.
pub fn command_signature(command: &str) -> Option<String> {
    join(unwrap_command(&argv(command)?))
}

/// An index lookup can ask for all the complete argv prefixes of an observed command.
/// Never let a bare multiplexer (such as `git`) match an arbitrary subcommand.
pub fn command_prefixes(command: &str) -> Vec<String> {
    let Some(words) = argv(command) else {
        return Vec::new();
    };
    let words = unwrap_command(&words);
    let single = words.len() == 1 || words.first().is_some_and(|word| word == "pytest");
    (if single { 1 } else { 2 }..=words.len())
        .filter(|&end| {
            !matches!(
                words[end - 1].as_str(),
                "-p" | "--package" | "-C" | "-m" | "--"
            )
        })
        .filter_map(|end| join(&words[..end]))
        .filter(|prefix| prefix.chars().count() <= 200)
        .collect()
}

/// Two adjacent words distinguish a command or qualified model from a generic word such as "test".
/// An explicit single-word tool, agent or model can also name a rule the way a prompt does.
pub fn command_rule_cues(command: &str) -> (Vec<String>, Vec<String>) {
    let Some(words) = argv(command) else {
        return (Vec::new(), Vec::new());
    };
    let words = unwrap_command(&words);
    let mut pairs = Vec::new();
    let mut names = Vec::new();
    let model = words
        .iter()
        .any(|arg| arg == "--model" || arg.starts_with("--model="));
    let mut previous = "";
    for arg in words {
        let (flag, value) = arg.split_once('=').unwrap_or((previous, arg));
        if (flag == "--model" || flag == "--tool" || (flag == "--agent" && !model))
            && !value.chars().any(char::is_whitespace)
        {
            let terms: Vec<_> = value
                .split(|c: char| !c.is_alphanumeric())
                .filter(|text| !text.is_empty())
                .collect();
            if let [name] = terms.as_slice()
                && name.len() >= 3
            {
                names.push(name.to_lowercase());
            }
            // Version numbers alone ("6 3") would match any rule that mentions that version.
            pairs.extend(
                terms
                    .windows(2)
                    .filter(|pair| !pair.iter().all(|t| t.chars().all(|c| c.is_ascii_digit())))
                    .map(|pair| pair.join(" ").to_lowercase()),
            );
        }
        previous = arg;
    }
    if let [program, subcommand, ..] = words
        && !subcommand.starts_with('-')
        && subcommand.chars().all(|c| c.is_alphanumeric() || c == '-')
    {
        let program = program.rsplit('/').next().unwrap_or(program);
        pairs.push(format!("{program} {}", subcommand.replace('-', " ")).to_lowercase());
    }
    (pairs, names)
}

/// Bare prose needs stronger evidence than a backticked command.
pub(super) fn documented_command(line: &str, backticked: bool) -> Option<String> {
    let line = line.trim();
    let explicit = line.strip_prefix("$ ");
    let line = explicit.unwrap_or_else(|| {
        line.strip_prefix("Run ")
            .or_else(|| line.strip_prefix("run "))
            .unwrap_or(line)
    });
    let words = argv(line)?;
    let words = unwrap_command(&words);
    let exe = words.first()?.as_str();
    if !COMMAND_PROGRAMS.contains(&exe) {
        return None;
    }
    let sub = words.get(1).map_or("", String::as_str);
    let command = match exe {
        "cargo" => matches!(
            sub,
            "test" | "nextest" | "build" | "check" | "clippy" | "fmt" | "run" | "bench"
        ),
        "git" => matches!(
            sub,
            "status"
                | "diff"
                | "log"
                | "show"
                | "fetch"
                | "pull"
                | "switch"
                | "checkout"
                | "merge"
                | "rebase"
                | "commit"
                | "push"
        ),
        "docker" => matches!(
            sub,
            "compose" | "build" | "run" | "exec" | "ps" | "logs" | "inspect"
        ),
        "kubectl" => matches!(
            sub,
            "get" | "describe" | "apply" | "logs" | "exec" | "rollout"
        ),
        "npm" | "pnpm" | "yarn" => {
            matches!(sub, "run" | "test" | "install" | "build" | "lint" | "exec")
        }
        "go" => matches!(sub, "test" | "build" | "run" | "fmt" | "mod" | "vet"),
        "make" | "just" => matches!(sub, "test" | "check" | "build" | "lint" | "clean"),
        "python" | "python3" | "node" | "bash" | "sh" => matches!(sub, "-m" | "-c") || is_file(sub),
        "pytest" => sub.is_empty() || sub.starts_with('-') || is_file(sub),
        _ => sub.starts_with('-'),
    };
    if (backticked && !sub.is_empty()) || explicit.is_some() || command {
        join(words).filter(|command| command.chars().count() <= 200)
    } else {
        None
    }
}

fn is_file(word: &str) -> bool {
    let shape = word.replace(' ', "_");
    looks_like_path(&shape) || is_bare_file(&shape)
}

/// File arguments of the same parsed command, with quotes removed before path normalization.
pub fn command_files(command: &str) -> Vec<String> {
    argv(command)
        .iter()
        .flat_map(|words| unwrap_command(words).iter().skip(1))
        .filter(|word| !word.starts_with('-') && is_file(word))
        .map(|word| normalize_path(word, None))
        .collect()
}

#[cfg(test)]
mod tests;
