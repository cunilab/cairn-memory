//! Shared skill input limits, in UTF-8 bytes.
pub const NAME_MAX: usize = 64;
pub const TITLE_MAX: usize = 80;
pub const DESCRIPTION_MAX: usize = 240;
pub const BODY_MAX: usize = 32_000;
pub const NOTE_MAX: usize = 240;
/// The most notes one session may leave on one version of a skill or instruction.
pub const NOTES_PER_SESSION: i64 = 5;
/// The longest session id kept with a note, in bytes.
pub const SESSION_ID_MAX: usize = 128;
pub const DEFAULT_LIMIT: u32 = 5;
pub const MAX_LIMIT: u32 = 20;
/// The most rows one console list page may ask for; agents stay at `MAX_LIMIT`.
pub const LIST_MAX_LIMIT: u32 = 100;
