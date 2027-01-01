//! How much Cairn may say, and how often. All of them are starting values, in bytes: 4 for a token.

/// One part of the opening. Claude Code cuts one output at 10,000 characters, Codex at about 2,500 tokens.
pub const PART: usize = 8_000;
pub const PARTS: usize = 2;
/// Lessons come at the start only when all of them fit in here. Else the agent gets the topics.
pub const LESSONS: usize = 6_000;
pub const WORK: usize = 600;
pub const TOPICS: usize = 400;
/// Codes that one line names before it only counts.
pub const NAMED: usize = 10;

pub const MESSAGE: usize = 800;
pub const MISTAKE: usize = 400;
pub const FILE: usize = 600;
pub const FAILED: usize = 1_200;
pub const SEARCH: usize = 4_800;
/// Rules that waited for their command or file come besides these numbers.
pub const WAITING_RULES: usize = 1_200;

/// For `message`, `mistake`, `file` and `failed` together, in one session.
pub const SESSION: usize = 6_000;
/// The end of it is only for `mistake` and `failed`.
pub const KEPT_FOR_MISTAKES: usize = 2_000;

/// A message needs this many shared words, with this share of the weight of one of its sentences.
pub const SHARED_WORDS: usize = 2;
pub const SHARE: f64 = 0.40;
/// Or it names the topic of a memory, when at most this many hold the words of that topic.
pub const TOPIC_HOLDS: usize = 3;
/// Or it is this near in meaning. A limit of all-MiniLM-L6-v2: another model needs its own.
pub const NEAR: f64 = 0.43;
/// A search also lists what is this near, because its words and names say more about it.
pub const NEAR_ALSO: f64 = 0.35;
/// So many of the nearest count.
pub const NEAREST: usize = 20;
/// A failed command needs this many shared words with its error, when it isn't named.
pub const ERROR_WORDS: usize = 3;

/// The server answers a moment in this many milliseconds, or what it found came too late.
pub const IN_TIME: u64 = 750;
/// A search asks the same again with this share of the same words.
pub const SAME_WORDS: f64 = 0.6;
/// A search that finds fewer than this here also counts what other places have.
pub const FEW: usize = 3;

/// A search gives this many, and at most `SEARCH_MOST`.
pub const SEARCH_LIMIT: usize = 5;
pub const SEARCH_MOST: usize = 20;
pub const QUERY: usize = 1_024;
