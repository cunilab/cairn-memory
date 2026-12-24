//! `cairn <command> --help`: one page for each command and one for each of its options.

pub struct Page {
    name: &'static str,
    about: &'static str,
    usage: &'static [&'static str],
    options: &'static [Option_],
    examples: &'static [&'static str],
}

struct Option_ {
    flag: &'static str,
    /// What follows the flag, if anything.
    value: &'static str,
    about: &'static str,
    examples: &'static [&'static str],
}

const PAGES: &[Page] = &[
    Page {
        name: "setup",
        about: "Connect this device to your Cairn server and set up the coding agents on it.",
        usage: &[
            "cairn setup",
            "cairn setup --agent <name>|--all [--yes]",
            "cairn setup [--url <server-url>] [--token <token>] [--agent ...]",
            "cairn setup <server-url> [--agent <name>] [--remove|--keep-native-memory|--gateway]",
            "cairn setup <agent> [--remove|--gateway]",
        ],
        options: &[
            Option_ {
                flag: "--agent",
                value: " <name>",
                about: "Set up one agent with the saved server and token. The name is claude, codex, \
                        opencode, grok, antigravity or hermes. `--agent --all` opens the checklist.",
                examples: &["cairn setup --agent codex", "cairn setup --agent --all"],
            },
            Option_ {
                flag: "--all",
                value: "",
                about: "After --agent: choose from a checklist of every supported agent. Agents \
                        already set up start ticked; while none is, the agents found start \
                        ticked. An agent that is not found and not set up cannot be ticked. Space \
                        ticks, Enter applies, Esc or Ctrl-C changes nothing. Unticking an agent \
                        that uses Cairn removes Cairn from it, after you confirm.",
                examples: &[
                    "cairn setup --agent --all",
                    "cairn setup --agent --all --yes",
                ],
            },
            Option_ {
                flag: "--url",
                value: " <server-url>",
                about: "Save the server URL only. The token is not asked for and not changed: a \
                        saved token stays, and without one it stays empty. The URL is https, or \
                        http for this machine only.",
                examples: &[
                    "cairn setup --url https://cairn.example.com",
                    "cairn setup --url https://cairn.example.com --token <token>",
                ],
            },
            Option_ {
                flag: "--token",
                value: " <token>",
                about: "Save the device token. It needs a saved server URL, or --url. A token typed \
                        here stays in your shell history and shows in the process list while the \
                        command runs. To keep it out, leave --token off and run \
                        `cairn setup <server-url>`, which asks for it, with hidden input on \
                        macOS and Linux.",
                examples: &[
                    "cairn setup --token <token>",
                    "cairn setup https://cairn.example.com",
                ],
            },
            Option_ {
                flag: "--remove",
                value: "",
                about: "With --agent <name>: remove Cairn's hooks, MCP entry and instructions from \
                        that agent. The saved server and token stay.",
                examples: &["cairn setup --agent codex --remove"],
            },
            Option_ {
                flag: "--gateway",
                value: "",
                about: "With --agent hermes: set up a Hermes chat gateway profile. Point \
                        HERMES_HOME at that profile.",
                examples: &[
                    "HERMES_HOME=/path/to/gateway/profile cairn setup --agent hermes --gateway",
                ],
            },
            Option_ {
                flag: "--keep-native-memory",
                value: "",
                about: "With --agent claude: leave Claude Code's own memory writes on.",
                examples: &["cairn setup --agent claude --keep-native-memory"],
            },
            Option_ {
                flag: "--yes",
                value: "",
                about: "With the checklist: show no list, set up every agent found and remove none.",
                examples: &["cairn setup --yes", "cairn setup --agent --all --yes"],
            },
        ],
        examples: &[
            "cairn setup",
            "cairn setup https://cairn.example.com --agent claude",
            "cairn setup --agent --all",
        ],
    },
    Page {
        name: "init",
        about: "Create or join the project of this folder and write .cairn/project.json.",
        usage: &["cairn init [name] [--yes] [--about <text>]"],
        options: &[
            Option_ {
                flag: "--yes",
                value: "",
                about: "Register again a project id that the server no longer knows.",
                examples: &["cairn init --yes"],
            },
            Option_ {
                flag: "--about",
                value: " <text>",
                about: "Set the one-line project description, at most 240 bytes.",
                examples: &["cairn init --about \"Billing service\""],
            },
        ],
        examples: &["cairn init", "cairn init \"Project name\""],
    },
    Page {
        name: "import",
        about: "Copy Claude Code's memory files for this project into Cairn.",
        usage: &["cairn import claude-memory [--yes]"],
        options: &[Option_ {
            flag: "--yes",
            value: "",
            about: "Import without asking. Without it you see a preview first.",
            examples: &["cairn import claude-memory --yes"],
        }],
        examples: &["cairn import claude-memory"],
    },
    Page {
        name: "fixes",
        about: "List or apply the fixes the server has for this device.",
        usage: &["cairn fixes", "cairn fixes apply [fx_id]"],
        options: &[],
        examples: &["cairn fixes", "cairn fixes apply"],
    },
    Page {
        name: "doctor",
        about: "Check the config, server, device token, project and agents on this device.",
        usage: &["cairn doctor"],
        options: &[],
        examples: &["cairn doctor"],
    },
    Page {
        name: "mcp",
        about: "Run the Cairn MCP server on stdin and stdout. Agents start it themselves.",
        usage: &["cairn mcp"],
        options: &[],
        examples: &["cairn mcp"],
    },
    Page {
        name: "outbox",
        about: "Send the hook events that are still waiting on this device.",
        usage: &["cairn outbox drain"],
        options: &[],
        examples: &["cairn outbox drain"],
    },
    Page {
        name: "hook",
        about: "Record and recall for one agent event. Agents run it from their hook settings.",
        usage: &["cairn hook <Event> --agent <name> --config <path> --cairn-managed"],
        options: &[],
        examples: &["cairn setup --agent claude   (writes these commands for you)"],
    },
    Page {
        name: "update",
        about: "Install the latest release.",
        usage: &["cairn update [--check]"],
        options: &[Option_ {
            flag: "--check",
            value: "",
            about: "Only report whether a newer release exists.",
            examples: &["cairn update --check"],
        }],
        examples: &["cairn update --check", "cairn update"],
    },
    Page {
        name: "version",
        about: "Print the version of this cairn.",
        usage: &["cairn --version", "cairn version"],
        options: &[],
        examples: &["cairn --version"],
    },
    Page {
        name: "search",
        about: "Search memories.",
        usage: &["cairn search <query> [--kind <kind>] [--limit <n>]"],
        options: &[
            Option_ {
                flag: "--kind",
                value: " <kind>",
                about: "Only this kind: decision, rule, gotcha, procedure, fact, preference, note, \
                        handoff or status.",
                examples: &["cairn search \"test database\" --kind decision"],
            },
            Option_ {
                flag: "--limit",
                value: " <n>",
                about: "Return at most this many results (default 5, at most 20).",
                examples: &["cairn search \"test database\" --limit 10"],
            },
        ],
        examples: &["cairn search \"disposable PostgreSQL schema\""],
    },
    Page {
        name: "get",
        about: "Read memories by id.",
        usage: &["cairn get <id>... [--detail]"],
        options: &[Option_ {
            flag: "--detail",
            value: "",
            about: "Also show the extra context kept in `detail`. Put it last.",
            examples: &["cairn get <id> --detail"],
        }],
        examples: &["cairn get <id>"],
    },
    Page {
        name: "save",
        about: "Save one memory from a JSON record, given as an argument or on stdin.",
        usage: &["cairn save [JSON-record|-]"],
        options: &[],
        examples: &[
            "cairn save '{\"kind\":\"fact\",\"title\":\"...\",\"summary\":\"...\",\"reason\":\"...\"}'",
            "cairn save - < record.json",
        ],
    },
    Page {
        name: "feedback",
        about: "Say whether a memory helped or was wrong.",
        usage: &["cairn feedback <id> helpful|wrong"],
        options: &[],
        examples: &["cairn feedback <id> helpful"],
    },
    Page {
        name: "forget",
        about: "Hide a memory you own from normal recall.",
        usage: &["cairn forget <id>"],
        options: &[],
        examples: &["cairn forget <id>"],
    },
];

/// The page `words` ask for: a command and, after it, whatever else was typed. The last option of
/// that command picks its own page. `None` when the first word is not a command.
pub fn page(words: &[&str]) -> Option<String> {
    let (command, rest) = words.split_first()?;
    let command = if *command == "--version" {
        "version"
    } else {
        command
    };
    let page = PAGES.iter().find(|page| page.name == command)?;
    let option = rest
        .iter()
        .rev()
        .find_map(|word| page.options.iter().find(|option| option.flag == *word));
    Some(match option {
        Some(option) => format!(
            "cairn {} {}{}\n\n{}\n\n{}",
            page.name,
            option.flag,
            option.value,
            wrap(option.about, 88),
            examples(option.examples)
        ),
        None => command_page(page),
    })
}

fn command_page(page: &Page) -> String {
    let mut text = format!(
        "cairn {}\n\n{}\n\nUsage:\n",
        page.name,
        wrap(page.about, 88)
    );
    for line in page.usage {
        text.push_str(&format!("  {line}\n"));
    }
    if !page.options.is_empty() {
        text.push_str("\nOptions:\n");
        for option in page.options {
            let name = format!("{}{}", option.flag, option.value);
            // The first sentence of the option's own page.
            let summary = option
                .about
                .split_inclusive(". ")
                .next()
                .unwrap_or_default();
            for (line, part) in wrap(summary, 62).lines().enumerate() {
                let name = if line == 0 { name.as_str() } else { "" };
                text.push_str(&format!("  {name:<23} {part}\n"));
            }
        }
        text.push_str(&format!(
            "  `cairn {} <option> --help` explains one of them.\n",
            page.name
        ));
    }
    text.push('\n');
    text.push_str(&examples(page.examples));
    text
}

fn examples(lines: &[&str]) -> String {
    let mut text = "Examples:".to_owned();
    for line in lines {
        text.push_str(&format!("\n  {line}"));
    }
    text
}

/// Prose in lines of `limit` columns or less.
fn wrap(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut column = 0;
    for word in text.split_whitespace() {
        let width = word.chars().count();
        if column > 0 && column + 1 + width > limit {
            out.push('\n');
            column = 0;
        } else if column > 0 {
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += width;
    }
    out
}
