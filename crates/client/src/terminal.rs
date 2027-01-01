//! A password or a token that a person types. It is never in the list of programs or in the shell's history.

use crate::Error;
use std::io::{self, BufRead, IsTerminal};
use std::process::{Command, Stdio};

/// One line from a person, without showing it where the terminal can hide it. None without a terminal, or when
/// it was cancelled.
pub fn hidden(prompt: &str) -> Result<Option<String>, Error> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Ok(None);
    }
    eprint!("{prompt}");
    let failed = |error: io::Error| Error::Input(format!("cannot read from the terminal: {error}"));
    let Some(shown) = hide_input() else {
        let mut line = String::new();
        stdin.lock().read_line(&mut line).map_err(failed)?;
        return Ok(Some(line.trim().to_owned()));
    };
    let typed = read_hidden(stdin.lock());
    stty(&[&shown]);
    eprintln!();
    typed.map_err(failed)
}

/// One line typed with echo off, or `None` when it was cancelled: Ctrl-C, end of input, or any
/// other control character, which would otherwise be saved as part of the token.
pub fn read_hidden(input: impl BufRead) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    // Byte by byte: Ctrl-C ends the terminal's line without a newline to wait for.
    for byte in input.bytes() {
        match byte? {
            b'\n' => {
                let token = String::from_utf8(line).ok();
                return Ok(token
                    .map(|token| token.trim().to_owned())
                    .filter(|token| !token.chars().any(char::is_control)));
            }
            3 => break,
            byte => line.push(byte),
        }
    }
    Ok(None)
}

/// Turns echo off and returns what `stty -g` printed before, to put back exactly.
pub fn hide_input() -> Option<String> {
    let shown = stty(&["-g"])?;
    // `-isig`: Ctrl-C, Ctrl-Z and Ctrl-\ arrive as characters instead of ending or stopping the
    // program with echo off. `eol ^C`: Ctrl-C ends the line, so the read returns.
    if stty(&["-echo", "-isig", "eol", "^C"]).is_none() {
        stty(&[&shown]);
        return None;
    }
    Some(shown)
}

/// shortcut: `stty` is unix only and may be missing; the caller falls back to visible input.
pub fn stty(args: &[&str]) -> Option<String> {
    if !cfg!(unix) {
        return None;
    }
    let output = Command::new("stty")
        .args(args)
        // `output` would give it no terminal to work on.
        .stdin(Stdio::inherit())
        .output()
        .ok()?;
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    output.status.success().then_some(printed)
}
