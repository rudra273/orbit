//! Segmentation: where one episode ends and the next begins
//! ([06 §3](../../../docs/architecture/06-memory-formation.md)).
//!
//! A conversation is cut where its topic or goal changes. Signals, cheapest first:
//! 1. a time gap;
//! 2. a topic shift: the words (or, where stored, the embeddings) of the turns before a point
//!    stop resembling the turns after it;
//! 3. a length cap, as a backstop.
//!
//! A boundary a connected AI reported is added on top as a pure split; it never changes the
//! automatic decisions, so rebuilding from the ledger gives the same episodes.
//!
//! **Streaming.** A decision at a gap reads only the turns of the current episode before it and a
//! fixed number after it. A gap too close to the end stays undecided until more turns arrive.
//! So segmenting a conversation in one go, or piece by piece from the start of its last episode,
//! gives the same boundaries (tested below).

use std::collections::HashMap;

/// One conversation turn, as segmentation sees it.
#[derive(Clone, Debug, Default)]
pub struct SegTurn {
    /// When it was said, in seconds.
    pub at: i64,
    /// Said by the user. Topic boundaries fall only before a user turn: the user changes the subject.
    pub user: bool,
    /// Content words, from [`terms`].
    pub terms: Vec<String>,
    /// The turn's embedding, when one is stored.
    pub vector: Option<Vec<f32>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// A silence longer than this starts a new episode.
    pub gap_secs: i64,
    /// Turns compared before a gap (fewer at the start of an episode).
    pub before: usize,
    /// Turns compared after a gap; a gap with fewer turns after it is undecided.
    pub after: usize,
    /// An episode is at least this many turns before a topic boundary may end it.
    pub min_len: usize,
    /// An episode longer than this is cut at the next user turn.
    pub max_len: usize,
    /// Below this cosine between the word counts of the two windows, the topic has shifted.
    pub lexical: f32,
    /// The same for embeddings, used when every compared turn has one.
    pub dense: f32,
    /// A window with fewer distinct words than this says nothing about the topic.
    pub min_terms: usize,
    /// Whether topic shifts start episodes at all (off leaves time gaps and the length cap).
    pub topic: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            gap_secs: 30 * 60,
            before: 4,
            after: 2,
            min_len: 2,
            max_len: 24,
            lexical: 0.08,
            dense: 0.45,
            min_terms: 3,
            topic: true,
        }
    }
}

/// Why an episode starts where it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The first turn given.
    Start,
    TimeGap,
    TopicShift,
    Length,
    /// Reported by a connected AI.
    Reported,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::TimeGap => "time_gap",
            Self::TopicShift => "topic_shift",
            Self::Length => "length",
            Self::Reported => "reported",
        }
    }
}

/// The index of the first turn of an episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boundary {
    pub index: usize,
    pub reason: Reason,
}

/// Episode starts in `turns`, in order; the first is always index 0. `reported` are turn indexes
/// a connected AI named as the start of a new topic.
pub fn boundaries(turns: &[SegTurn], reported: &[usize], params: &Params) -> Vec<Boundary> {
    if turns.is_empty() {
        return Vec::new();
    }
    let mut out = vec![Boundary {
        index: 0,
        reason: Reason::Start,
    }];
    let mut start = 0;
    for i in 1..turns.len() {
        let reason = if turns[i].at - turns[i - 1].at > params.gap_secs {
            Some(Reason::TimeGap)
        } else if i - start >= params.max_len && (turns[i].user || i - start >= params.max_len + 4) {
            Some(Reason::Length)
        } else if topic_shift(turns, start, i, params) {
            Some(Reason::TopicShift)
        } else {
            None
        };
        if let Some(reason) = reason {
            out.push(Boundary { index: i, reason });
            start = i;
        }
    }
    for &i in reported {
        if i > 0 && i < turns.len() && !out.iter().any(|b| b.index == i) {
            out.push(Boundary {
                index: i,
                reason: Reason::Reported,
            });
        }
    }
    out.sort_by_key(|b| b.index);
    out
}

/// True when the gap before turn `i` is a topic boundary: a user turn follows it, the episode
/// is long enough, and the windows around it differ.
fn topic_shift(turns: &[SegTurn], start: usize, i: usize, p: &Params) -> bool {
    if !p.topic || !turns[i].user || i - start < p.min_len {
        return false;
    }
    closeness(turns, start, i, p).is_some_and(|here| here < 1.0)
}

/// How alike the turns before and after the gap at `i` are, as a share of the boundary threshold
/// (below 1.0 means a shift). `None` while the gap is undecided: too few turns after it, or a
/// time gap inside the window after it.
fn closeness(turns: &[SegTurn], start: usize, i: usize, p: &Params) -> Option<f32> {
    if i + p.after > turns.len() {
        return None;
    }
    let before = &turns[start.max(i.saturating_sub(p.before))..i];
    let after = &turns[i..i + p.after];
    if after.windows(2).any(|w| w[1].at - w[0].at > p.gap_secs) {
        return None;
    }
    if before.iter().chain(after).all(|t| t.vector.is_some()) {
        let (a, b) = (mean(before), mean(after));
        return Some(cosine(&a, &b) / p.dense);
    }
    let (a, b) = (bag(before), bag(after));
    if a.len() < p.min_terms || b.len() < p.min_terms {
        return Some(1.0);
    }
    Some(bag_cosine(&a, &b) / p.lexical)
}

fn bag(turns: &[SegTurn]) -> HashMap<&str, f32> {
    let mut bag = HashMap::new();
    for term in turns.iter().flat_map(|t| &t.terms) {
        *bag.entry(term.as_str()).or_insert(0.0) += 1.0;
    }
    bag
}

fn bag_cosine(a: &HashMap<&str, f32>, b: &HashMap<&str, f32>) -> f32 {
    let dot: f32 = a.iter().filter_map(|(k, x)| b.get(k).map(|y| x * y)).sum();
    let norm = |m: &HashMap<&str, f32>| m.values().map(|x| x * x).sum::<f32>().sqrt();
    let n = norm(a) * norm(b);
    if n == 0.0 { 0.0 } else { dot / n }
}

fn mean(turns: &[SegTurn]) -> Vec<f32> {
    let dims = turns[0].vector.as_ref().map_or(0, Vec::len);
    let mut sum = vec![0.0; dims];
    for v in turns.iter().filter_map(|t| t.vector.as_ref()) {
        for (s, x) in sum.iter_mut().zip(v) {
            *s += x;
        }
    }
    sum
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    let n = norm(a) * norm(b);
    if n == 0.0 { 0.0 } else { dot / n }
}

/// Words too common to say anything about a topic.
const STOP: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "you", "are", "was", "but", "not", "have", "has", "had", "can",
    "could", "should", "would", "will", "what", "when", "where", "which", "who", "how", "why", "does", "did", "from",
    "into", "than", "then", "them", "they", "there", "their", "your", "our", "its", "it's", "about", "just", "also",
    "any", "all", "one", "out", "use", "get", "got", "let", "make", "want", "need", "like", "some", "more", "most",
    "very", "been", "being", "were", "here", "yes", "okay", "thanks", "thank", "please", "sure", "well", "now", "too",
    "i'm", "i'll", "don't", "it", "is", "to", "of", "in", "on", "at", "as", "by", "be", "or", "an", "if", "so", "do",
    "we", "my", "me", "no", "up",
];

/// The content words of a text: lower case, three letters or more, without common words, with a
/// plural `s` removed so "limits" and "limit" match.
pub fn terms(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .map(|w| w.trim_matches('\'').to_lowercase())
        .map(|w| w.strip_suffix("'s").map(String::from).unwrap_or(w))
        .filter(|w| w.chars().count() >= 3 && !STOP.contains(&w.as_str()))
        .map(|w| match w.strip_suffix('s') {
            Some(stem) if stem.chars().count() >= 3 && !stem.ends_with('s') => stem.to_string(),
            _ => w,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(at: i64, user: bool, text: &str) -> SegTurn {
        SegTurn {
            at,
            user,
            terms: terms(text),
            vector: None,
        }
    }

    fn talk() -> Vec<SegTurn> {
        vec![
            turn(
                0,
                true,
                "How should I write a retry loop with exponential backoff and jitter?",
            ),
            turn(
                10,
                false,
                "A retry loop needs exponential backoff; add jitter so retries do not synchronise.",
            ),
            turn(20, true, "And what backoff cap makes sense for the retry loop?"),
            turn(
                30,
                false,
                "Cap the retry backoff at thirty seconds and keep the jitter.",
            ),
            turn(
                40,
                true,
                "Separately: which database index suits a tenant column in PostgreSQL?",
            ),
            turn(
                50,
                false,
                "A btree index on the tenant column; PostgreSQL uses it for equality filters.",
            ),
            turn(
                60,
                true,
                "Does the PostgreSQL index also help range scans on the tenant column?",
            ),
            turn(
                70,
                false,
                "Yes, a btree index serves range scans on that column in PostgreSQL.",
            ),
        ]
    }

    #[test]
    fn a_topic_shift_starts_an_episode_at_the_users_turn() {
        let found = boundaries(&talk(), &[], &Params::default());
        assert_eq!(
            found,
            vec![
                Boundary {
                    index: 0,
                    reason: Reason::Start
                },
                Boundary {
                    index: 4,
                    reason: Reason::TopicShift
                }
            ]
        );
    }

    #[test]
    fn a_long_silence_starts_an_episode() {
        let mut turns = talk();
        for t in &mut turns[2..] {
            t.at += 3 * 3600;
        }
        let found = boundaries(&turns, &[], &Params::default());
        assert!(found.contains(&Boundary {
            index: 2,
            reason: Reason::TimeGap
        }));
    }

    #[test]
    fn a_reported_boundary_is_a_pure_split() {
        let auto = boundaries(&talk(), &[], &Params::default());
        let with = boundaries(&talk(), &[2, 4, 99], &Params::default());
        assert_eq!(
            with.len(),
            auto.len() + 1,
            "index 4 is already a boundary; 99 is out of range"
        );
        assert!(with.contains(&Boundary {
            index: 2,
            reason: Reason::Reported
        }));
        for b in &auto {
            assert!(with.contains(b), "automatic boundaries are unchanged");
        }
    }

    #[test]
    fn a_very_long_episode_is_cut_at_a_user_turn() {
        let turns: Vec<SegTurn> = (0..60)
            .map(|i| turn(i * 10, i % 2 == 0, "the retry loop backoff jitter question again"))
            .collect();
        let found = boundaries(&turns, &[], &Params::default());
        assert_eq!(found.iter().map(|b| b.index).collect::<Vec<_>>(), vec![0, 24, 48]);
        assert!(found[1..].iter().all(|b| b.reason == Reason::Length));
    }

    #[test]
    fn piece_by_piece_equals_all_at_once() {
        let mut turns = talk();
        turns.extend(talk().into_iter().map(|mut t| {
            t.at += 100;
            t
        }));
        let params = Params::default();
        let whole: Vec<usize> = boundaries(&turns, &[], &params).iter().map(|b| b.index).collect();
        for step in 1..=3 {
            // Feed `step` turns at a time, each time re-reading from the start of the last episode.
            let mut starts = vec![0usize];
            let mut seen = 0;
            while seen < turns.len() {
                seen = (seen + step).min(turns.len());
                let from = *starts.last().unwrap();
                let found = boundaries(&turns[from..seen], &[], &params);
                starts.extend(found.iter().skip(1).map(|b| from + b.index));
            }
            assert_eq!(starts, whole, "step {step}");
        }
    }

    #[test]
    fn embeddings_decide_when_every_compared_turn_has_one() {
        let mut turns = talk();
        for (i, t) in turns.iter_mut().enumerate() {
            t.terms.clear();
            t.vector = Some(if i < 4 { vec![1.0, 0.0] } else { vec![0.0, 1.0] });
        }
        let found = boundaries(&turns, &[], &Params::default());
        assert_eq!(found.iter().map(|b| b.index).collect::<Vec<_>>(), vec![0, 4]);
    }

    #[test]
    fn terms_drop_common_words_and_plurals() {
        assert_eq!(
            terms("What are the rate limits for Heron's API?"),
            vec!["rate", "limit", "heron", "api"]
        );
    }
}
