use crate::capture::WorkContext;
use crate::memory::model::Rank;
use crate::memory::{Kind, Memory, Scope, Status};

/// Total of every adjustment, as a share of the fused score.
pub const ADJUST_CAP: f32 = 0.30;
const FRESH_SECONDS: i64 = 30 * 86_400;
const FADED_PENALTY: f32 = -0.10;

/// The score multiplier is `1 + adjust`: scope closeness, status, freshness, explicit feedback,
/// kind, a lower rank for a candidate, and repeated proof, capped at ±30 %. Reading a memory
/// never raises its score (A17).
pub fn adjust(m: &Memory, ctx: &WorkContext, now: i64) -> f32 {
    adjust_with(m, ctx, now, 0.05, 0.02)
}

/// `adjust` with the vote and proof coefficients replaced. The ±0.10 vote clamp and the ±0.30
/// sum clamp stay. Live search calls [`adjust`].
pub fn adjust_with(
    m: &Memory,
    ctx: &WorkContext,
    now: i64,
    vote_coeff: f32,
    proof_coeff: f32,
) -> f32 {
    let scope = match m.scope {
        _ if ctx.project_id.is_some()
            && ctx.branch.is_some()
            && m.context.branch == ctx.branch
            && m.project_id == ctx.project_id =>
        {
            0.10
        }
        Scope::Project if ctx.project_id.is_some() && m.project_id == ctx.project_id => 0.05,
        Scope::Global => -0.05,
        _ => 0.0,
    };
    let status = match m.status {
        Status::Superseded => -0.30,
        Status::Active if m.stale_cause.is_some() => -0.20,
        _ => 0.0,
    };
    let fresh = if now - m.updated_at <= FRESH_SECONDS {
        0.05
    } else {
        0.0
    };
    let net = m.usage.helpful as f32 - m.usage.wrong as f32;
    let used = (vote_coeff * net).clamp(-0.10, 0.10);
    let kind = match m.kind {
        Kind::Rule | Kind::Decision => 0.10,
        Kind::Gotcha | Kind::Procedure => 0.05,
        Kind::Fact | Kind::Preference | Kind::Status => 0.0,
        Kind::Note => -0.05,
        Kind::Handoff => -0.10,
    };
    let candidate = if m.rank == Rank::Candidate {
        -0.10
    } else {
        0.0
    };
    // `proof_coeff` for each save after the first, and no more than three extra saves.
    let proof = proof_coeff * (m.proof_count.min(4) as f32 - 1.0);
    let faded = if m.faded_at.is_some() {
        FADED_PENALTY
    } else {
        0.0
    };
    (scope + status + fresh + used + kind + candidate + proof + faded)
        .clamp(-ADJUST_CAP, ADJUST_CAP)
}

/// The stale label after the votes changed. An inactive row, or a row whose cause is `missing`,
/// keeps its cause. Otherwise `wrong >= 2`, or `wrong >= 1` with the owner among them, labels the
/// row `feedback`; a feedback label clears once that no longer holds. Votes never change status.
pub fn cause_after_votes(
    status: Status,
    cause: Option<&str>,
    wrong: u32,
    owner_wrong: bool,
) -> Option<&str> {
    if status != Status::Active || cause == Some("missing") {
        return cause;
    }
    if wrong >= 2 || (wrong >= 1 && owner_wrong) {
        Some("feedback")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::memory;

    fn ctx() -> WorkContext {
        WorkContext {
            project_id: Some("p1".into()),
            branch: Some("main".into()),
            ..WorkContext::default()
        }
    }

    #[test]
    fn adjust_is_capped() {
        let mut best = memory("a", Kind::Rule, Scope::Project);
        best.context.branch = Some("main".into());
        best.usage.helpful = 9;
        assert_eq!(adjust(&best, &ctx(), 0), ADJUST_CAP);
        let mut worst = memory("b", Kind::Handoff, Scope::Global);
        worst.stale_cause = Some("feedback".into());
        worst.usage.wrong = 9;
        worst.updated_at = -100 * 86_400;
        assert_eq!(adjust(&worst, &ctx(), 0), -ADJUST_CAP);
    }

    #[test]
    fn branch_closeness_needs_a_project_context() {
        // Without a project, another repo's "main" must not look close.
        let mut m = memory("a", Kind::Fact, Scope::Personal);
        m.context.branch = Some("main".into());
        m.updated_at = -100 * 86_400;
        let no_project = WorkContext {
            branch: Some("main".into()),
            ..WorkContext::default()
        };
        assert_eq!(adjust(&m, &no_project, 0), 0.0);
    }

    #[test]
    fn reading_never_raises_the_score() {
        let mut m = memory("a", Kind::Fact, Scope::Personal);
        m.updated_at = -100 * 86_400;
        let before = adjust(&m, &ctx(), 0);
        m.usage.fetched = 99;
        assert_eq!(adjust(&m, &ctx(), 0), before);
        assert_eq!(before, 0.0);
    }

    #[test]
    fn staleness_rule() {
        let after = |status, cause, wrong, owner| cause_after_votes(status, cause, wrong, owner);
        assert_eq!(after(Status::Active, None, 1, false), None);
        assert_eq!(after(Status::Active, None, 1, true), Some("feedback"));
        assert_eq!(after(Status::Active, None, 2, false), Some("feedback"));
        assert_eq!(
            after(Status::Superseded, Some("feedback"), 0, false),
            Some("feedback")
        );
        // The voter who made it stale changes their vote: the label clears.
        assert_eq!(after(Status::Active, Some("feedback"), 0, false), None);
        assert_eq!(after(Status::Active, Some("feedback"), 1, false), None);
        assert_eq!(
            after(Status::Active, Some("feedback"), 1, true),
            Some("feedback")
        );
        // A memory labelled for a missing file is not changed by votes.
        assert_eq!(
            after(Status::Active, Some("missing"), 0, false),
            Some("missing")
        );
        assert_eq!(
            after(Status::Active, Some("missing"), 2, true),
            Some("missing")
        );
    }

    #[test]
    fn candidate_ranks_lower() {
        use crate::memory::model::Rank;

        let mut normal = memory("a", Kind::Fact, Scope::Personal);
        normal.updated_at = -100 * 86_400;
        normal.rank = Rank::Normal;
        let mut candidate = normal.clone();
        candidate.rank = Rank::Candidate;
        let plain = WorkContext::default();
        assert_eq!(adjust(&normal, &plain, 0), 0.0);
        assert_eq!(adjust(&candidate, &plain, 0), -0.10);

        let mut low = memory("b", Kind::Handoff, Scope::Global);
        low.stale_cause = Some("missing".into());
        low.usage.wrong = 9;
        low.updated_at = -100 * 86_400;
        low.rank = Rank::Candidate;
        assert_eq!(adjust(&low, &ctx(), 0), -ADJUST_CAP);
    }

    #[test]
    fn superseded_sits_at_the_floor() {
        use crate::memory::model::Rank;

        let mut m = memory("a", Kind::Fact, Scope::Personal);
        m.updated_at = -100 * 86_400;
        m.status = Status::Superseded;
        let plain = WorkContext::default();
        assert_eq!(adjust(&m, &plain, 0), -ADJUST_CAP);
        m.rank = Rank::Candidate;
        assert_eq!(adjust(&m, &plain, 0), -ADJUST_CAP);
    }

    #[test]
    fn proof_count_boost_capped() {
        let mut plain_memory = memory("a", Kind::Fact, Scope::Personal);
        plain_memory.updated_at = -100 * 86_400;
        let plain = WorkContext::default();
        assert_eq!(adjust(&plain_memory, &plain, 0), 0.0);
        plain_memory.proof_count = 2;
        assert_eq!(adjust(&plain_memory, &plain, 0), 0.02);
        plain_memory.proof_count = 3;
        assert_eq!(adjust(&plain_memory, &plain, 0), 0.04);
        plain_memory.proof_count = 4;
        assert_eq!(adjust(&plain_memory, &plain, 0), 0.06);
        plain_memory.proof_count = 9;
        assert_eq!(adjust(&plain_memory, &plain, 0), 0.06);
        assert_eq!(adjust_with(&plain_memory, &plain, 0, 0.0, 0.04), 0.12);
        plain_memory.proof_count = 1;
        plain_memory.usage.helpful = 9;
        assert_eq!(adjust_with(&plain_memory, &plain, 0, 0.10, 0.0), 0.10);
        plain_memory.usage.helpful = 1;
        assert_eq!(adjust_with(&plain_memory, &plain, 0, 0.0, 0.02), 0.0);

        let mut best = memory("b", Kind::Rule, Scope::Project);
        best.context.branch = Some("main".into());
        best.usage.helpful = 9;
        best.proof_count = 9;
        assert_eq!(adjust(&best, &ctx(), 0), ADJUST_CAP);

        let mut low = memory("c", Kind::Handoff, Scope::Global);
        low.stale_cause = Some("feedback".into());
        low.usage.wrong = 9;
        low.updated_at = -100 * 86_400;
        low.proof_count = 9;
        assert_eq!(adjust(&low, &ctx(), 0), -ADJUST_CAP);
    }
}
