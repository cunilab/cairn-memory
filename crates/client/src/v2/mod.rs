//! The side of 0.2.0 that runs on a computer: what agents call, type and get. Only with `CAIRN_V2=1`.
//!
//! `here` knows where the agent works, `checks` reads the files behind a memory, `tools` holds the five
//! tools, and `cli` the same as commands.

pub mod background;
pub(crate) mod checks;
pub mod cli;
pub mod doctor;
pub mod files;
pub(crate) mod follow;
pub(crate) mod here;
pub(crate) mod outside;
pub(crate) mod ran;
pub(crate) mod session;
pub(crate) mod settings;
pub mod stack;
pub(crate) mod tools;
pub mod uninstall;
pub mod up;

/// 0.2.0 is switched on for this process.
pub fn on() -> bool {
    std::env::var("CAIRN_V2").is_ok_and(|value| value == "1")
}

/// The help of a command for the server or for the whole computer.
pub fn help(name: &str) -> Option<String> {
    let text = match name {
        "up" => up::HELP,
        "uninstall" => uninstall::HELP,
        _ => return None,
    };
    Some(text.to_owned())
}
