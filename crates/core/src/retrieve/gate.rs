//! The relevance gate and the absolute relevance score. A vector channel always lists its nearest
//! neighbours, so without a gate an unrelated query still gets cards; and a rank-only score
//! (reciprocal-rank fusion) says nothing about how good a match is: on a store of three notes it
//! is the same for a perfect and a poor match, so the kind and freshness adjustments, not the
//! text, decided the order.

/// Share of the query's lexemes the memory contains.
pub const COVERAGE_MIN: f32 = 0.5;
/// Cosine that keeps a hit with no word in common (a paraphrase). Measured on bench v2 (see
/// `bench/README.md`): 0.43 leaks no weak query.
pub const COSINE_STRONG: f32 = 0.43;
/// Cosine a words-only hit (coverage at least `COVERAGE_MIN`) needs when the memory has an
/// embedding. A word the query shares with every note of a store (the project's own name) is not
/// evidence on its own. On bench v2 every kept gold with coverage >= 0.5 has cosine >= 0.38.
pub const COSINE_WITH_WORDS: f32 = 0.35;
/// A query that names a file or symbol the memory cites is a strong match by itself.
pub const ENTITY_RELEVANCE: f32 = 0.7;
/// Cosine at and below this adds nothing to the relevance; `1.0` adds everything.
const COSINE_FLOOR: f32 = 0.25;

/// What the candidate load measured for one hit.
#[derive(Clone, Copy, Debug)]
pub struct GateInput {
    pub entity_hit: bool,
    pub coverage: f32,
    /// `None` without a query vector or a stored embedding.
    pub cosine: Option<f32>,
}

pub fn keep(g: &GateInput) -> bool {
    g.entity_hit
        || g.cosine.is_some_and(|c| c >= COSINE_STRONG)
        || (g.coverage >= COVERAGE_MIN && g.cosine.is_none_or(|c| c >= COSINE_WITH_WORDS))
}

/// How well the memory matches the query, 0.0..=1.0, from the same measurements as the gate and
/// independent of every other candidate: the mean of the words it shares (coverage) and the
/// meaning it shares (cosine, 0 at 0.25, 1 at 1.0). A memory with no embedding yet (just saved)
/// is judged on its words alone, so it is not ranked below the rest for being new. An entity hit
/// is at least `ENTITY_RELEVANCE`.
pub fn relevance(g: &GateInput) -> f32 {
    let words = g.coverage.clamp(0.0, 1.0);
    let base = match g.cosine {
        Some(c) => (words + ((c - COSINE_FLOOR) / (1.0 - COSINE_FLOOR)).clamp(0.0, 1.0)) / 2.0,
        None => words,
    };
    if g.entity_hit {
        base.max(ENTITY_RELEVANCE)
    } else {
        base
    }
}

/// The lowest relevance at which the search score alone makes a note a candidate after a message.
/// Also the bar for a skill hint.
pub const PROMPT_RELEVANCE_MIN: f32 = 0.60;
/// The lowest relevance at which the score of words and meaning alone shows a note after a message.
/// A note below it can still be shown for the rare words it shares. The bench prompts cannot tell
/// 0.60 from 0.80 here, so this is a choice for silence: see `bench/prompt-recall-0.1.25.md`.
pub const PROMPT_CARD_MIN: f32 = 0.70;
/// Share of the prompt's word weight (rare words weigh more) that lets a note speak up. Set on 24
/// task prompts and 59 off-topic ones over the bench corpus, without a model: see
/// `bench/prompt-recall-0.1.24.md`.
pub const PROMPT_WEIGHT_MIN: f32 = 0.35;
/// One rare word in common is a coincidence too often.
const PROMPT_SHARED_MIN: usize = 2;
/// Only the two best candidates within this share of the best score can become the card.
pub const PROMPT_NEAR_BEST: f32 = 0.7;
/// Two cards with scores within this share of each other fit equally well: use decides.
pub const PROMPT_TIE: f32 = 0.95;

/// The words one text of the prompt shares with a note.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SharedWords {
    pub count: usize,
    /// `count` over the words of the text.
    pub coverage: f32,
    /// The same share with every word weighted by how rare it is in the store.
    pub weight: f32,
}

/// The score of a note for an automatic prompt card, or `None` when it stays quiet. A task prompt
/// has many words that no note has, so plain coverage stays low for the right note. Rare words
/// count more here. The score never falls when the shared words or the cosine rise.
pub fn prompt_relevance(g: &GateInput, shared: SharedWords) -> Option<f32> {
    let search = relevance(g);
    let search = (keep(g) && search >= PROMPT_RELEVANCE_MIN).then_some(search);
    let words = enough_words(g, shared).then_some(shared.weight);
    [search, words].into_iter().flatten().reduce(f32::max)
}

/// Whether a candidate fits the message well enough to be its card. A shared file, folder or name
/// does not count here: it makes a note a candidate, but a message that names a folder is not about
/// every note of that folder, and opening the file brings its notes anyway.
pub fn prompt_fits_well(g: &GateInput, shared: SharedWords) -> bool {
    let text = GateInput {
        entity_hit: false,
        ..*g
    };
    enough_words(g, shared) || (keep(&text) && relevance(&text) >= PROMPT_CARD_MIN)
}

/// The words path: enough rare words in common, and some meaning when there is a vector.
fn enough_words(g: &GateInput, shared: SharedWords) -> bool {
    shared.count >= PROMPT_SHARED_MIN
        && shared.weight >= PROMPT_WEIGHT_MIN
        && g.cosine.is_none_or(|cosine| cosine >= COSINE_WITH_WORDS)
}

/// How much a prompt word says about a note that has it: `notes` in the store, `with_word` of them
/// with the word. A word no note has weighs as much as a word one note has.
pub fn word_weight(notes: i64, with_word: i64) -> f32 {
    (1.0 + notes.max(1) as f32 / with_word.max(1) as f32).ln()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(entity_hit: bool, coverage: f32, cosine: Option<f32>) -> GateInput {
        GateInput {
            entity_hit,
            coverage,
            cosine,
        }
    }

    #[test]
    fn gate_keeps_entity_coverage_or_cosine() {
        assert!(keep(&input(true, 0.0, None)));
        assert!(keep(&input(false, 0.5, None)));
        assert!(keep(&input(false, 0.0, Some(COSINE_STRONG))));
        // Some shared words do not lower the cosine bar.
        assert!(!keep(&input(false, 0.2, Some(0.30))));
    }

    #[test]
    fn a_prompt_score_never_falls_when_the_match_gets_better() {
        let steps = [0.0, 0.1, 0.2, 0.35, 0.41, 0.5, 0.6, 0.7, 0.8, 1.0];
        let cosines: Vec<Option<f32>> = steps.iter().copied().map(Some).collect();
        let score = |coverage: f32, cosine| {
            let shared = SharedWords {
                count: (coverage * 10.0) as usize,
                coverage,
                weight: coverage,
            };
            prompt_relevance(&input(false, coverage, cosine), shared).unwrap_or(0.0)
        };
        for pair in steps.windows(2) {
            for &cosine in cosines.iter().chain(&[None]) {
                assert!(
                    score(pair[1], cosine) >= score(pair[0], cosine),
                    "{pair:?} {cosine:?}"
                );
            }
        }
        for pair in cosines.windows(2) {
            for coverage in steps {
                assert!(
                    score(coverage, pair[1]) >= score(coverage, pair[0]),
                    "{pair:?} {coverage}"
                );
            }
        }
    }

    #[test]
    fn a_task_prompt_needs_two_shared_words_with_enough_weight() {
        let words = |count, weight| SharedWords {
            count,
            coverage: 0.2,
            weight,
        };
        let quiet = input(false, 0.2, None);
        assert_eq!(prompt_relevance(&quiet, words(2, 0.36)), Some(0.36));
        assert_eq!(prompt_relevance(&quiet, words(2, 0.34)), None);
        assert_eq!(prompt_relevance(&quiet, words(1, 0.9)), None);
        // With a vector, the same words still need some meaning in common.
        assert_eq!(
            prompt_relevance(&input(false, 0.2, Some(0.30)), words(3, 0.6)),
            None
        );
        assert!(prompt_relevance(&input(false, 0.2, Some(0.40)), words(3, 0.6)).is_some());
    }

    #[test]
    fn a_card_must_fit_better_than_a_candidate() {
        let none = SharedWords::default();
        let below = input(false, 0.65, None);
        assert_eq!(prompt_relevance(&below, none), Some(0.65));
        assert!(!prompt_fits_well(&below, none));
        assert!(prompt_fits_well(&input(false, PROMPT_CARD_MIN, None), none));
        // Rare words in common show it at any search score.
        let words = SharedWords {
            count: 2,
            coverage: 0.2,
            weight: 0.4,
        };
        assert!(prompt_fits_well(&input(false, 0.2, None), words));
        // A shared folder or name makes a candidate, not a card.
        let named = input(true, 0.0, Some(0.2));
        assert_eq!(prompt_relevance(&named, none), Some(ENTITY_RELEVANCE));
        assert!(!prompt_fits_well(&named, none));
        assert!(prompt_fits_well(&input(true, 0.0, None), words));
    }

    #[test]
    fn a_rare_word_weighs_more_and_an_unknown_word_weighs_as_a_rare_one() {
        assert!(word_weight(200, 1) > word_weight(200, 50));
        assert_eq!(word_weight(200, 0), word_weight(200, 1));
        assert_eq!(word_weight(0, 0), word_weight(1, 1));
    }

    #[test]
    fn gate_bounds_are_exact_edges() {
        let just_under = |bound: f32| bound - 0.001;
        assert!(!keep(&input(false, 0.0, Some(just_under(COSINE_STRONG)))));
        assert!(!keep(&input(false, just_under(COVERAGE_MIN), None)));
        // A single shared word in a long query keeps nothing on its own, whatever the corpus size.
        assert!(!keep(&input(false, 0.2, None)));
    }

    #[test]
    fn gate_asks_words_only_hits_for_some_meaning_when_there_is_an_embedding() {
        // "cairn" is in every note of a Cairn store: half the query, but no evidence by itself.
        assert!(!keep(&input(false, 0.5, Some(0.30))));
        assert!(keep(&input(false, 0.5, Some(COSINE_WITH_WORDS))));
        // Without an embedding (a note saved a moment ago) the words decide.
        assert!(keep(&input(false, 0.5, None)));
        // A paraphrase and an entity hit need no words.
        assert!(keep(&input(false, 0.0, Some(COSINE_STRONG))));
        assert!(keep(&input(true, 0.0, Some(0.1))));
    }

    #[test]
    fn relevance_is_absolute_and_ignores_the_other_candidates() {
        let r = |coverage, cosine| relevance(&input(false, coverage, cosine));
        // A full match with close meaning beats a half match, whoever else is in the store.
        assert!(r(1.0, Some(0.6)) > r(0.5, Some(0.4)));
        assert!((r(1.0, Some(1.0)) - 1.0).abs() < 1e-6);
        assert_eq!(r(0.0, Some(0.2)), 0.0);
        // No embedding yet: the words alone, not a penalty for being new.
        assert_eq!(r(1.0, None), 1.0);
        assert_eq!(r(0.5, None), 0.5);
        // An entity hit has a floor.
        assert_eq!(relevance(&input(true, 0.0, Some(0.2))), ENTITY_RELEVANCE);
        assert_eq!(relevance(&input(true, 1.0, None)), 1.0);
    }

    #[test]
    fn gate_drops_single_shared_word_without_meaning() {
        assert!(!keep(&input(false, 0.33, Some(0.10))));
        assert!(!keep(&input(false, 0.33, None)));
        assert!(!keep(&input(false, 0.0, None)));
    }
}
