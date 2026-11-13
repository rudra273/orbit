//! Weaving: choosing what fits in a token budget, and at what resolution
//! ([08 §9](../../../docs/architecture/08-retrieval.md)).
//!
//! Each piece can be shown at three resolutions — a gist, a statement with its provenance, or
//! that plus the user's words — worth `q = 0.6, 0.8, 1.0`. The choice maximises
//!
//! `Σ_facets √(Σ_pieces rel(piece, facet) · q)  +  λ · Σ_pieces importance · q`
//!
//! within the budget. The square root makes coverage concave, so a second piece on a covered
//! facet is worth less than the first on an uncovered one: diversity without a separate
//! redundancy term. The objective is monotone submodular, so the greedy choice by marginal gain
//! per token (raising a piece's resolution counts as a step) has a constant-factor guarantee.
//!
//! Order: stable pieces first (identity, project brief), so a caller's prompt cache stays warm;
//! then the rest with the most important at the start and the end. Everything carries its id
//! and is framed as data, not instructions.

use std::collections::HashMap;

const QUALITY: [f32; 3] = [0.6, 0.8, 1.0];
const LAMBDA: f32 = 0.3;

/// Something that could go into the context.
#[derive(Clone, Debug)]
pub struct Piece {
    pub id: String,
    /// What it covers: the entities and topics it is about.
    pub facets: Vec<String>,
    /// `0.0..=1.0`.
    pub importance: f32,
    /// Rarely changes (identity, a project brief): placed first.
    pub stable: bool,
    /// Gist, statement with provenance, statement with provenance and quote.
    pub renderings: [String; 3],
}

/// What was chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Woven {
    pub text: String,
    pub tokens: usize,
    /// Pieces left out for lack of budget.
    pub omitted: usize,
}

/// Approximate tokens: four characters each, at least one per line.
pub fn tokens(text: &str) -> usize {
    text.len().div_ceil(4).max(1)
}

pub fn weave(pieces: &[Piece], budget: usize) -> Woven {
    let mut level: Vec<Option<usize>> = vec![None; pieces.len()];
    let mut used = 0usize;
    let mut coverage: HashMap<&str, f32> = HashMap::new();
    loop {
        let mut best: Option<(f32, usize, usize, usize)> = None; // (gain per token, piece, level, cost)
        for (i, p) in pieces.iter().enumerate() {
            let from = level[i].map_or(0, |l| l + 1);
            for (to, (quality, rendering)) in QUALITY.iter().zip(&p.renderings).enumerate().skip(from) {
                let cost = tokens(rendering) - level[i].map_or(0, |l| tokens(&p.renderings[l]));
                if used + cost > budget {
                    continue;
                }
                let dq = quality - level[i].map_or(0.0, |l| QUALITY[l]);
                let facet_gain: f32 = p
                    .facets
                    .iter()
                    .map(|f| {
                        let c = coverage.get(f.as_str()).copied().unwrap_or(0.0);
                        (c + dq).sqrt() - c.sqrt()
                    })
                    .sum();
                let gain = facet_gain + LAMBDA * p.importance * dq;
                let rate = gain / cost.max(1) as f32;
                if gain > 0.0 && best.is_none_or(|b| rate > b.0) {
                    best = Some((rate, i, to, cost));
                }
            }
        }
        let Some((_, i, to, cost)) = best else { break };
        let dq = QUALITY[to] - level[i].map_or(0.0, |l| QUALITY[l]);
        for f in &pieces[i].facets {
            *coverage.entry(f.as_str()).or_default() += dq;
        }
        level[i] = Some(to);
        used += cost;
    }

    let mut stable: Vec<usize> = (0..pieces.len())
        .filter(|&i| level[i].is_some() && pieces[i].stable)
        .collect();
    let mut rest: Vec<usize> = (0..pieces.len())
        .filter(|&i| level[i].is_some() && !pieces[i].stable)
        .collect();
    stable.sort_by_key(|&i| i);
    rest.sort_by(|&a, &b| pieces[b].importance.total_cmp(&pieces[a].importance).then(a.cmp(&b)));
    // Most important at the start and the end: 1st, 3rd, 5th … 6th, 4th, 2nd.
    let ends: Vec<usize> = rest
        .iter()
        .step_by(2)
        .copied()
        .chain(rest.iter().skip(1).step_by(2).rev().copied())
        .collect();
    let lines: Vec<&str> = stable
        .iter()
        .chain(&ends)
        .map(|&i| pieces[i].renderings[level[i].expect("chosen")].as_str())
        .collect();
    let text = lines.join("\n");
    Woven {
        tokens: used,
        omitted: level.iter().filter(|l| l.is_none()).count(),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(id: &str, facet: &str, importance: f32, len: usize) -> Piece {
        let base = "x".repeat(len);
        Piece {
            id: id.into(),
            facets: vec![facet.into()],
            importance,
            stable: false,
            renderings: [
                format!("{id} {base}"),
                format!("{id} {base}{base}"),
                format!("{id} {base}{base}{base}"),
            ],
        }
    }

    #[test]
    fn covers_new_facets_before_repeating_one() {
        let pieces = vec![
            piece("a1", "a", 0.5, 20),
            piece("a2", "a", 0.5, 20),
            piece("b1", "b", 0.5, 20),
        ];
        let woven = weave(&pieces, 14);
        assert!(woven.text.contains("a1") && woven.text.contains("b1"), "{}", woven.text);
        assert!(!woven.text.contains("a2"));
        assert_eq!(woven.omitted, 1);
    }

    #[test]
    fn spends_spare_budget_on_resolution_and_keeps_within_it() {
        let pieces = vec![piece("a", "a", 1.0, 20)];
        let small = weave(&pieces, 8);
        let large = weave(&pieces, 100);
        assert!(small.tokens <= 8 && large.tokens <= 100);
        assert!(large.text.len() > small.text.len(), "more budget, higher resolution");
    }

    #[test]
    fn stable_pieces_come_first() {
        let mut card = piece("card", "user", 0.1, 4);
        card.stable = true;
        let pieces = vec![piece("task", "t", 1.0, 4), card];
        assert!(weave(&pieces, 100).text.starts_with("card"));
    }
}
