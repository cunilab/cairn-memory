use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    static FINISH: Cell<Option<Instant>> = const { Cell::new(None) };
}

const HOST_MARGIN: Duration = Duration::from_millis(500);
const WRITE_MARGIN: Duration = Duration::from_millis(150);

pub(super) fn start(agent: &str, event: &str) {
    let ms = match (agent, event) {
        ("opencode" | "hermes", "PreToolUse") => 2500,
        ("opencode", _) => 4000,
        ("hermes", "Instruction") => 2000,
        ("hermes", "PostToolUse") => 7000,
        ("hermes", "Tool") => 65000,
        ("hermes", _) => 6000,
        (_, "PreToolUse" | "PostToolUseFailure" | "SessionEnd") => 3000,
        (_, "UserPromptSubmit" | "PreInvocation") => 5000,
        _ => 10000,
    };
    let limit = super::deadline(Duration::from_millis(ms));
    FINISH.set(Some(Instant::now() + limit.saturating_sub(HOST_MARGIN)));
}

pub(super) fn shorten(timeout: Duration) {
    let end = Instant::now() + timeout.saturating_sub(HOST_MARGIN);
    FINISH.set(Some(FINISH.get().map_or(end, |finish| finish.min(end))));
}

pub(crate) fn active() -> bool {
    FINISH.get().is_some()
}

pub(super) fn local(timeout: Duration) -> Duration {
    FINISH.get().map_or(timeout, |finish| {
        timeout.min(finish.saturating_duration_since(Instant::now()))
    })
}

/// Leave time after the last network or Git operation to record work for replay.
pub(crate) fn network(timeout: Duration) -> Duration {
    FINISH.get().map_or(timeout, |finish| {
        timeout.min(
            finish
                .saturating_duration_since(Instant::now())
                .saturating_sub(WRITE_MARGIN),
        )
    })
}

/// Whether a network call of the full `timeout` still fits before the write margin.
pub(crate) fn fits(timeout: Duration) -> bool {
    network(timeout) >= timeout
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_fits_only_when_its_whole_timeout_is_left() {
        shorten(HOST_MARGIN + Duration::from_millis(800));
        assert!(fits(Duration::from_millis(500)));
        assert!(!fits(Duration::from_secs(1)));
        shorten(Duration::ZERO);
        assert!(!fits(Duration::from_millis(1)));
    }
}
