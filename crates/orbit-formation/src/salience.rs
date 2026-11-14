//! Salience: how much processing a turn earns
//! ([06 §6](../../../docs/architecture/06-memory-formation.md)).
//!
//! Everything is stored and searchable. Salience only decides what is handed to a connected AI
//! for extraction, and in what order. The score is `σ(b + Σ w·x)` over features Orbit can read
//! without a model: what the words signal ([`signals`]) and what memory knows about them
//! ([`Known`]). The weights are hand-set; they are to be fitted to labels of what should have
//! been remembered once such labels exist.
//!
//! A misjudgement costs latency, never information: a low tier is promoted when its turns are
//! recalled.

/// What the words of a turn signal on their own.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Signals {
    /// "remember", "from now on", "always", "never", "note that".
    pub intent: bool,
    /// "let's go with", "we decided", "going with", "I prefer".
    pub decision: bool,
    /// "actually", "I was wrong", "correction", "not X".
    pub correction: bool,
    /// A sentence that states something: four words or more, not a question.
    pub statement: bool,
    /// Every sentence is a question.
    pub question_only: bool,
    /// "I", "we", "my", "our": about the speaker and their things.
    pub first_person: bool,
    /// A name: a capitalised word that does not start a sentence.
    pub named: bool,
    /// Longer than a few lines.
    pub long: bool,
}

/// What memory adds about a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Known {
    /// Said by the user (an assistant's words weigh less).
    pub user: bool,
    /// Exact values: commands, versions, numbers with units, paths.
    pub literals: bool,
    /// Words that point at a catalogued predicate ("hosted on", "rate limit").
    pub predicate_cue: bool,
    /// Names an entity Orbit already knows.
    pub entity: bool,
    /// Touches a slot Orbit has a belief about, without repeating the believed value.
    pub differs: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weights {
    pub bias: f32,
    pub intent: f32,
    pub decision: f32,
    pub correction: f32,
    pub statement: f32,
    pub question_only: f32,
    pub first_person: f32,
    pub named: f32,
    pub long: f32,
    pub user: f32,
    pub literals: f32,
    /// Counted only when the turn also names something or speaks in the first person: a cue
    /// needs a subject to be about.
    pub predicate_cue: f32,
    pub entity: f32,
    pub differs: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            bias: -2.2,
            intent: 2.5,
            decision: 1.8,
            correction: 2.2,
            statement: 0.8,
            question_only: -0.8,
            first_person: 0.5,
            named: 0.6,
            long: 0.3,
            user: 0.6,
            literals: 0.8,
            predicate_cue: 1.0,
            entity: 0.9,
            differs: 1.2,
        }
    }
}

/// Processing tiers. `Full` is extracted first; `Light` after it; `Raw` waits until it is
/// promoted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Raw = 0,
    Light = 1,
    Full = 2,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    pub light: f32,
    pub full: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self { light: 0.3, full: 0.6 }
    }
}

impl Thresholds {
    pub fn tier(&self, score: f32) -> Tier {
        if score >= self.full {
            Tier::Full
        } else if score >= self.light {
            Tier::Light
        } else {
            Tier::Raw
        }
    }
}

const INTENT: &[&str] = &[
    "remember",
    "from now on",
    "always",
    "never",
    "note that",
    "don't forget",
    "keep in mind",
];
const DECISION: &[&str] = &[
    "let's go with",
    "lets go with",
    "go with that",
    "going with",
    "we decided",
    "i decided",
    "decided to",
    "decision",
    "we picked",
    "i picked",
    "we chose",
    "i chose",
    "we'll use",
    "i'll use",
    "let's use",
    "let's keep",
    "i prefer",
    "we prefer",
    "sounds good, do",
    "do that",
    "ship it",
];
const CORRECTION: &[&str] = &[
    "actually",
    "i was wrong",
    "had it wrong",
    "correction",
    "i meant",
    "instead of",
    "no longer",
    "not anymore",
    "scratch that",
    "changed my mind",
];
const FIRST_PERSON: &[&str] = &[
    "i", "we", "my", "our", "i'm", "we're", "i've", "we've", "i'd", "i'll", "we'll", "mine",
];

/// Reads the signals in a turn's text.
pub fn signals(text: &str) -> Signals {
    let lower = format!(" {} ", text.to_lowercase());
    let has = |cues: &[&str]| cues.iter().any(|c| phrase_in(&lower, c));
    let sentences: Vec<&str> = text
        .split_inclusive(['.', '!', '?', '\n'])
        .map(str::trim)
        .filter(|s| s.chars().any(char::is_alphanumeric))
        .collect();
    let question = |s: &&str| s.ends_with('?');
    Signals {
        intent: has(INTENT),
        decision: has(DECISION),
        correction: has(CORRECTION),
        statement: sentences
            .iter()
            .any(|s| !question(s) && s.split_whitespace().count() >= 4),
        question_only: !sentences.is_empty() && sentences.iter().all(question),
        first_person: has(FIRST_PERSON),
        named: sentences.iter().any(|s| names_something(s)),
        long: text.chars().count() > 400,
    }
}

/// True when `cue` appears in `lower` as whole words.
fn phrase_in(lower: &str, cue: &str) -> bool {
    lower.match_indices(cue).any(|(at, _)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + cue.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '\'');
        edge(before) && edge(after)
    })
}

/// A capitalised word after the first of a sentence, other than "I" and all-capital
/// abbreviations ("API", "HTTP"), which are vocabulary more often than names.
fn names_something(sentence: &str) -> bool {
    sentence.split_whitespace().skip(1).any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        w.chars().count() >= 2
            && w.chars().next().is_some_and(char::is_uppercase)
            && w.chars().any(char::is_lowercase)
            && !w.starts_with("I'")
    })
}

/// The salience of one turn, in `0.0..1.0`.
pub fn score(s: &Signals, k: &Known, w: &Weights) -> f32 {
    let on = |flag: bool, weight: f32| if flag { weight } else { 0.0 };
    let about_something = s.named || s.first_person || k.entity;
    let z = w.bias
        // Intent, decisions and corrections are the user's to make; an assistant's "never do X"
        // is advice.
        + on(s.intent && k.user, w.intent)
        + on(s.decision && k.user, w.decision)
        + on(s.correction && k.user, w.correction)
        + on(s.statement, w.statement)
        + on(s.question_only, w.question_only)
        + on(s.first_person, w.first_person)
        + on(s.named, w.named)
        + on(s.long && k.user, w.long)
        + on(k.user, w.user)
        + on(k.literals, w.literals)
        + on(k.predicate_cue && about_something, w.predicate_cue)
        + on(k.entity, w.entity)
        + on(k.differs, w.differs);
    1.0 / (1.0 + (-z).exp())
}

/// Spillover between neighbours: `s′ⱼ = max(sⱼ, γ^|i−j| · sᵢ)`. A strong item lifts the ones
/// next to it, since the reasoning around a decision rarely looks important alone. With
/// `gamma = 0` nothing changes.
pub fn spill(scores: &[f32], gamma: f32) -> Vec<f32> {
    (0..scores.len())
        .map(|j| {
            scores
                .iter()
                .enumerate()
                .map(|(i, s)| s * gamma.powi(i.abs_diff(j) as i32))
                .fold(scores[j], f32::max)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tier(text: &str, known: Known) -> Tier {
        Thresholds::default().tier(score(&signals(text), &known, &Weights::default()))
    }

    const USER: Known = Known {
        user: true,
        literals: false,
        predicate_cue: false,
        entity: false,
        differs: false,
    };

    #[test]
    fn typical_utterances_land_in_the_expected_tier() {
        assert_eq!(tier("thanks, that works", USER), Tier::Raw);
        assert_eq!(
            tier("How should I write a retry loop with exponential backoff?", USER),
            Tier::Raw
        );
        assert_eq!(tier("ok, let's go with that.", USER), Tier::Full);
        assert_eq!(tier("From now on always use pnpm.", USER), Tier::Full);
        assert_eq!(
            tier("Actually I was wrong earlier — the limit is 200, not 100.", USER),
            Tier::Full
        );
        let cue = Known {
            predicate_cue: true,
            ..USER
        };
        assert_eq!(
            tier("I prefer Rust for the core Orbit engine because it is fast.", cue),
            Tier::Full
        );
        assert_eq!(tier("Asha Rao leads Heron.", cue), Tier::Full);
        // An assistant's general advice, even when a cue word appears, is not about anything.
        let assistant = Known {
            user: false,
            predicate_cue: true,
            ..USER
        };
        assert_eq!(
            tier(
                "A queue hides latency but not throughput limits. Keep the failure path visible.",
                assistant
            ),
            Tier::Raw
        );
    }

    #[test]
    fn signals_read_whole_words() {
        assert!(signals("We never deploy on Fridays.").intent);
        assert!(!signals("The neverending story continues.").intent);
        assert!(signals("How do I do it? Why?").question_only);
        assert!(!signals("How do I do it? This is for Heron.").question_only);
        assert!(signals("We run it on Fly.io today.").named);
        assert!(!signals("Timeouts belong on every call.").named);
    }

    #[test]
    fn spillover_lifts_neighbours_and_zero_changes_nothing() {
        let scores = [0.1, 0.9, 0.1, 0.1];
        assert_eq!(spill(&scores, 0.0), scores);
        let lifted = spill(&scores, 0.5);
        assert!((lifted[0] - 0.45).abs() < 1e-6 && (lifted[2] - 0.45).abs() < 1e-6);
        assert!((lifted[3] - 0.225).abs() < 1e-6);
        assert_eq!(lifted[1], 0.9);
    }
}
