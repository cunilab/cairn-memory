//! The commands in one line of a shell, as they are compared with `instead_of`: word by word, without what
//! only stands in front of them.

/// Words that run the command behind them.
const IN_FRONT: [&str; 8] = [
    "sudo", "env", "time", "nohup", "command", "exec", "then", "do",
];

/// `FOO=1 sudo npm  test && make` is `npm test` and `make`. Text in quotes and here-documents stays whole.
pub fn commands(line: &str) -> Vec<String> {
    split(line).iter().filter_map(|part| bare(part)).collect()
}

/// The command starts with the words of `warned`.
pub fn starts_with(command: &str, warned: &str) -> bool {
    let mut words = command.split_whitespace();
    let mut warned = warned.split_whitespace().peekable();
    warned.peek().is_some() && warned.all(|word| words.next() == Some(word))
}

fn bare(part: &str) -> Option<String> {
    let mut words = part.split_whitespace().skip_while(|word| {
        let name = word.split('=').next().unwrap_or_default();
        let sets = word.contains('=')
            && !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        sets || IN_FRONT.contains(word) || matches!(*word, "(" | "{" | "!")
    });
    let first = words.next()?.trim_start_matches(['(', '{']);
    let rest = words.map(|word| format!(" {word}")).collect::<String>();
    let command = format!("{first}{rest}");
    (!command.is_empty() && !command.starts_with('#')).then_some(command)
}

/// Cuts at `&&`, `||`, `;`, `|`, `&` and line breaks outside of quotes.
fn split(line: &str) -> Vec<String> {
    let line = without_documents(line);
    let (mut parts, mut part, mut quote) = (Vec::new(), String::new(), None);
    let mut letters = line.chars().peekable();
    while let Some(c) = letters.next() {
        match (quote, c) {
            (_, '\\') if quote != Some('\'') => {
                match letters.next() {
                    Some('\n') => part.push(' '),
                    Some(next) => part.extend([c, next]),
                    None => part.push(c),
                }
                continue;
            }
            (Some(open), _) if open == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            // `2>&1` and `&>` aren't the end of a command.
            (None, '&') if part.ends_with(['>', '<']) || letters.peek() == Some(&'>') => {}
            (None, '&' | '|' | ';' | '\n') => {
                parts.push(std::mem::take(&mut part));
                continue;
            }
            _ => {}
        }
        part.push(c);
    }
    parts.push(part);
    parts
}

/// The lines between `<<EOF` and `EOF` are text and no commands.
fn without_documents(line: &str) -> String {
    let (mut out, mut until): (Vec<&str>, Option<String>) = (Vec::new(), None);
    for row in line.lines() {
        if let Some(end) = &until {
            if row.trim() == end {
                until = None;
            }
            continue;
        }
        if let Some((_, after)) = row.split_once("<<")
            && !after.starts_with('<')
        {
            let word = after
                .trim_start_matches('-')
                .split_whitespace()
                .next()
                .unwrap_or_default();
            let word: String = word
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            until = (!word.is_empty()).then_some(word);
        }
        out.push(row);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_cut_into_its_commands() {
        assert_eq!(
            commands("FOO=1 sudo npm  test -- -q && (cd web; make)"),
            ["npm test -- -q", "cd web", "make)"]
        );
        assert_eq!(
            commands("cargo test 2>&1 | tail -5"),
            ["cargo test 2>&1", "tail -5"]
        );
        assert_eq!(
            commands("git commit -m \"a && b; c\" &"),
            ["git commit -m \"a && b; c\""]
        );
        assert_eq!(
            commands("python3 - <<'EOF'\nnpm test\nEOF\nmake x"),
            ["python3 - <<'EOF'", "make x"]
        );
        assert_eq!(commands("npm \\\n  install\n# npm test\n"), ["npm install"]);
        assert_eq!(commands("  "), Vec::<String>::new());
    }

    #[test]
    fn a_warning_compares_whole_words() {
        assert!(
            starts_with("npm install left-pad", "npm install")
                && starts_with("npm install", "npm  install")
        );
        assert!(
            !starts_with("npm installer", "npm install")
                && !starts_with("npm", "npm install")
                && !starts_with("npm", "")
        );
    }
}
