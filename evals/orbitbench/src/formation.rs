//! Segmentation and salience, measured against what the corpus knows
//! ([15 §4](../../../docs/validation/15-evaluation.md)).
//!
//! - **Boundaries:** an episode should start where a session's topic changes. Precision, recall
//!   and F1 count exact positions; WindowDiff (Pevzner & Hearst, 2002) also credits near misses
//!   (0 is perfect).
//! - **Salience:** every turn that states a fact should be in an episode extraction will reach
//!   (`Full` or `Light`), while as little of the rest as possible is sent to a connected AI.

use crate::Corpus;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub gold_boundaries: usize,
    pub predicted_boundaries: usize,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    pub window_diff: f64,
    pub episodes: usize,
    /// Fact-stating turns by tier: raw, light, full.
    pub facts: [usize; 3],
    /// Characters of conversation by tier: raw, light, full.
    pub chars: [usize; 3],
    /// Characters in exchanges that state a fact: what a perfect gate would send.
    pub fact_chars: usize,
    /// Up to five fact turns left in the raw tier.
    pub missed: Vec<String>,
}

impl Report {
    /// The share of fact turns extraction will reach.
    pub fn fact_reach(&self) -> f64 {
        share(self.facts[1] + self.facts[2], self.facts.iter().sum())
    }

    /// The share of conversation text handed to a connected AI.
    pub fn text_sent(&self) -> f64 {
        share(self.chars[1] + self.chars[2], self.chars.iter().sum())
    }

    pub fn table(&self) -> String {
        let pct = |n: usize, of: usize| format!("{:.1}%", 100.0 * share(n, of));
        let (facts, chars): (usize, usize) = (self.facts.iter().sum(), self.chars.iter().sum());
        format!(
            "Segmentation: {} episodes · {} gold boundaries, {} predicted · precision {:.3} · recall {:.3} · F1 {:.3} · WindowDiff {:.3}\n\
             Salience:     fact turns full {} · light {} · raw {} (reach {:.4})\n\
             \x20             text      full {} · light {} · raw {} (sent to extraction {:.3}; exchanges stating a fact are {:.3})",
            self.episodes,
            self.gold_boundaries,
            self.predicted_boundaries,
            self.precision,
            self.recall,
            self.f1,
            self.window_diff,
            pct(self.facts[2], facts),
            pct(self.facts[1], facts),
            pct(self.facts[0], facts),
            self.fact_reach(),
            pct(self.chars[2], chars),
            pct(self.chars[1], chars),
            pct(self.chars[0], chars),
            self.text_sent(),
            share(self.fact_chars, chars),
        )
    }
}

fn share(n: usize, of: usize) -> f64 {
    if of == 0 { 0.0 } else { n as f64 / of as f64 }
}

/// Reads the episodes Orbit formed for a loaded corpus and scores them.
pub async fn report(
    pool: &PgPool,
    tenant: Uuid,
    corpus: &Corpus,
    ids: &HashMap<String, Uuid>,
) -> anyhow::Result<Report> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await?;
    let rows: Vec<(Uuid, i32, i16, bool)> = sqlx::query_as(
        "select e.evidence_id, e.seq, p.tier, p.seq_from = e.seq from evidence e
         join episode p on p.tenant_id = e.tenant_id and p.episode_id = e.episode_id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let episodes: i64 = sqlx::query_scalar("select count(*) from episode")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let placed: HashMap<Uuid, (i16, bool)> = rows
        .into_iter()
        .map(|(id, _, tier, starts)| (id, (tier, starts)))
        .collect();

    let mut r = Report {
        episodes: episodes as usize,
        ..Report::default()
    };
    let (mut hit, mut wd_errors, mut wd_windows) = (0usize, 0usize, 0usize);
    for session in &corpus.sessions {
        let n = session.turns.len();
        let mut gold = vec![false; n];
        let mut predicted = vec![false; n];
        for (i, turn) in session.turns.iter().enumerate() {
            let Some(&(tier, starts)) = ids.get(&turn.key).and_then(|id| placed.get(id)) else {
                anyhow::bail!("turn {} has no episode; run segmentation first", turn.key);
            };
            gold[i] = i > 0 && turn.topic != session.turns[i - 1].topic;
            predicted[i] = i > 0 && starts;
            let tier = tier.clamp(0, 2) as usize;
            r.chars[tier] += turn.text.len();
            if turn.topic.starts_with("fact:") {
                r.fact_chars += turn.text.len();
            }
            if turn.fact.is_some() {
                r.facts[tier] += 1;
                if tier == 0 && r.missed.len() < 5 {
                    r.missed.push(turn.text.chars().take(120).collect());
                }
            }
        }
        r.gold_boundaries += gold.iter().filter(|b| **b).count();
        r.predicted_boundaries += predicted.iter().filter(|b| **b).count();
        hit += gold.iter().zip(&predicted).filter(|(g, p)| **g && **p).count();
        let (errors, windows) = window_diff(&gold, &predicted);
        wd_errors += errors;
        wd_windows += windows;
    }
    r.precision = share(hit, r.predicted_boundaries);
    r.recall = share(hit, r.gold_boundaries);
    r.f1 = if hit == 0 {
        0.0
    } else {
        2.0 * r.precision * r.recall / (r.precision + r.recall)
    };
    r.window_diff = share(wd_errors, wd_windows);
    Ok(r)
}

/// WindowDiff for one sequence: windows of half the mean gold segment length in which the two
/// segmentations disagree on the number of boundaries, and the number of windows. `starts[i]` is
/// true when a segment starts at item `i`.
pub fn window_diff(gold: &[bool], predicted: &[bool]) -> (usize, usize) {
    let n = gold.len();
    let segments = 1 + gold.iter().filter(|b| **b).count();
    let k = (n / segments / 2).max(1);
    if n <= k {
        return (0, 0);
    }
    let count = |starts: &[bool], i: usize| starts[i + 1..=i + k].iter().filter(|b| **b).count();
    let errors = (0..n - k).filter(|&i| count(gold, i) != count(predicted, i)).count();
    (errors, n - k)
}

/// Pk (Beeferman et al., 1999) for one sequence: pairs of items `k` apart that the two
/// segmentations place differently (same segment in one, different segments in the other), and
/// the number of pairs.
pub fn pk(gold: &[bool], predicted: &[bool]) -> (usize, usize) {
    let n = gold.len();
    let segments = 1 + gold.iter().filter(|b| **b).count();
    let k = (n / segments / 2).max(1);
    if n <= k {
        return (0, 0);
    }
    let apart = |starts: &[bool], i: usize| starts[i + 1..=i + k].iter().any(|b| *b);
    let errors = (0..n - k).filter(|&i| apart(gold, i) != apart(predicted, i)).count();
    (errors, n - k)
}

/// Boundary quality on an annotated dialogue set, with no database: the same pure segmenter
/// Orbit runs, on words alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DialogueScore {
    pub dialogues: usize,
    pub gold_boundaries: usize,
    pub predicted_boundaries: usize,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    pub pk: f64,
    pub window_diff: f64,
}

#[derive(serde::Deserialize)]
struct DialogueFile {
    dial_data: HashMap<String, Vec<Dialogue>>,
}

#[derive(serde::Deserialize)]
struct Dialogue {
    turns: Vec<DialogueTurn>,
}

#[derive(serde::Deserialize)]
struct DialogueTurn {
    role: String,
    utterance: String,
    topic_id: i64,
}

/// Scores the segmenter on a file in the SuperDialseg JSON layout (`dial_data` → set → dialogues
/// → turns with `role`, `utterance`, `topic_id`), as DialSeg711 is distributed.
pub fn score_dialogues(json: &[u8], params: &orbit_formation::segment::Params) -> anyhow::Result<DialogueScore> {
    use orbit_formation::segment::{SegTurn, boundaries, terms};
    let file: DialogueFile = serde_json::from_slice(json)?;
    let mut score = DialogueScore::default();
    let (mut hit, mut pk_errors, mut wd_errors, mut windows) = (0usize, 0usize, 0usize, 0usize);
    for dialogue in file.dial_data.values().flatten() {
        let turns: Vec<SegTurn> = dialogue
            .turns
            .iter()
            .enumerate()
            .map(|(i, t)| SegTurn {
                at: i as i64,
                user: t.role == "user",
                terms: terms(&t.utterance),
                vector: None,
            })
            .collect();
        let n = turns.len();
        let gold: Vec<bool> = (0..n)
            .map(|i| i > 0 && dialogue.turns[i].topic_id != dialogue.turns[i - 1].topic_id)
            .collect();
        let mut predicted = vec![false; n];
        for b in boundaries(&turns, &[], params).iter().skip(1) {
            predicted[b.index] = true;
        }
        score.dialogues += 1;
        score.gold_boundaries += gold.iter().filter(|b| **b).count();
        score.predicted_boundaries += predicted.iter().filter(|b| **b).count();
        hit += gold.iter().zip(&predicted).filter(|(g, p)| **g && **p).count();
        let (e, w) = pk(&gold, &predicted);
        pk_errors += e;
        wd_errors += window_diff(&gold, &predicted).0;
        windows += w;
    }
    score.precision = share(hit, score.predicted_boundaries);
    score.recall = share(hit, score.gold_boundaries);
    score.f1 = if hit == 0 {
        0.0
    } else {
        2.0 * score.precision * score.recall / (score.precision + score.recall)
    };
    score.pk = share(pk_errors, windows);
    score.window_diff = share(wd_errors, windows);
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_diff_is_zero_for_a_match_and_counts_near_misses_less_than_far_ones() {
        let b = |at: &[usize]| (0..12).map(|i| at.contains(&i)).collect::<Vec<bool>>();
        let gold = b(&[4, 8]);
        assert_eq!(window_diff(&gold, &gold).0, 0);
        let near = window_diff(&gold, &b(&[5, 8])).0;
        let none = window_diff(&gold, &b(&[])).0;
        assert!(near > 0 && near < none, "near {near}, none {none}");
    }
}
