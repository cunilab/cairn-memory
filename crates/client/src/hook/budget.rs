use std::cell::Cell;
use std::thread::{Builder, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

thread_local! {
    static FINISH: Cell<Option<Instant>> = const { Cell::new(None) };
}

const WRITE_MARGIN: Duration = Duration::from_millis(150);
const COLD_RELEASE_MARGIN: Duration = Duration::from_millis(1050);

/// Kept back from the host's limit for what the budget cannot see: process launch before it starts
/// (a cold first launch of a new binary costs about 0.3 to 0.55 s on macOS), the exit after it
/// ends, and state writes. A third of the limit, at most one second.
fn reserve(limit: Duration) -> Duration {
    (limit / 3).min(Duration::from_secs(1))
}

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
    FINISH.set(Some(
        Instant::now() + limit.saturating_sub(reserve(limit).max(COLD_RELEASE_MARGIN)),
    ));
}

pub(super) fn shorten(timeout: Duration) {
    let end = Instant::now() + timeout.saturating_sub(reserve(timeout).max(COLD_RELEASE_MARGIN));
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

/// Give a parallel request the hook's existing cutoff, including time already spent.
pub(super) fn spawn<'scope, T: Send + 'scope>(
    scope: &'scope Scope<'scope, '_>,
    run: impl FnOnce() -> T + Send + 'scope,
) -> std::io::Result<ScopedJoinHandle<'scope, T>> {
    let finish = FINISH.get();
    Builder::new().spawn_scoped(scope, move || {
        FINISH.set(finish);
        run()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_fits_only_when_its_whole_timeout_is_left() {
        shorten(Duration::from_millis(2200));
        assert!(fits(Duration::from_millis(500)));
        assert!(!fits(Duration::from_secs(1)));
        shorten(Duration::ZERO);
        assert!(!fits(Duration::from_millis(1)));
    }

    #[test]
    fn the_reserve_is_a_third_of_the_limit_and_at_most_a_second() {
        assert_eq!(
            reserve(Duration::from_millis(1500)),
            Duration::from_millis(500)
        );
        assert_eq!(reserve(Duration::from_secs(3)), Duration::from_secs(1));
        assert_eq!(reserve(Duration::from_secs(65)), Duration::from_secs(1));
    }
}
