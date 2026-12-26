//! Typed Spreading Activation ([08 §5](../../../docs/architecture/08-retrieval.md)).
//!
//! A personalised random walk from the seeds, computed with the local "push" method: activation
//! at a node keeps a share `ρ` and passes the rest to its neighbours in proportion to
//! `θ[intent][edge type] · edge weight · trust(neighbour)`. Normalising by the total out-weight
//! gives the fan effect: a hub spreads thinly, a rare entity passes nearly everything on. Work
//! is bounded by about `1 / (ε · ρ)` pushes, whatever the size of the graph.
//!
//! Walked only over beliefs valid at the reference time, and never through stop nodes (the
//! owner, hubs). Versions of one slot then compete: the one valid at the reference time keeps
//! its activation and the others are demoted (lateral inhibition), except for `evolution`.

use crate::graph::{EdgeKind, Graph, NodeKind};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};

/// What the question is after; it sets which edges conduct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Fact,
    Episode,
    Evolution,
    Rationale,
    Associative,
    Project,
}

const INTENTS: [Intent; 6] = [
    Intent::Fact,
    Intent::Episode,
    Intent::Evolution,
    Intent::Rationale,
    Intent::Associative,
    Intent::Project,
];

/// The starting weights of 08 §5.3, by intent (columns in [`INTENTS`] order). To be learned
/// from logged outcomes.
fn theta(intent: Intent, kind: EdgeKind) -> f32 {
    let row: [f32; 6] = match kind {
        EdgeKind::About | EdgeKind::SameAs => [1.0, 0.6, 0.6, 0.6, 1.0, 1.0],
        EdgeKind::SupportedBy => [0.6, 1.0, 0.6, 0.8, 0.6, 0.4],
        EdgeKind::Supersedes | EdgeKind::Refines => [0.2, 0.2, 1.5, 0.8, 0.2, 0.3],
        EdgeKind::RationaleFor | EdgeKind::AlternativeTo => [0.3, 0.3, 0.6, 1.5, 0.4, 0.6],
        EdgeKind::Next => [0.2, 1.2, 0.4, 0.3, 0.3, 0.5],
        EdgeKind::Associated => [0.0, 0.1, 0.0, 0.1, 1.0, 0.1],
    };
    row[INTENTS
        .iter()
        .position(|i| *i == intent)
        .expect("every intent has a column")]
}

/// The restart probability `ρ` by intent: lower spreads further.
fn restart(intent: Intent) -> f32 {
    match intent {
        Intent::Fact => 0.6,
        Intent::Associative => 0.3,
        _ => 0.5,
    }
}

/// Stop pushing residue below this, relative to a node's out-weight.
const EPSILON: f32 = 1e-4;
/// Activation left to a version that does not hold at the reference time.
const INHIBITED: f32 = 0.2;

/// Activation per node index, from seeds given as (node index, weight).
pub fn spread(graph: &Graph, seeds: &[(u32, f32)], intent: Intent, at: DateTime<Utc>) -> HashMap<u32, f32> {
    let rho = restart(intent);
    let total: f32 = seeds.iter().map(|(_, w)| w.max(0.0)).sum();
    if total <= 0.0 {
        return HashMap::new();
    }
    let mut kept: HashMap<u32, f32> = HashMap::new();
    let mut residue: HashMap<u32, f32> = HashMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    for &(node, w) in seeds {
        *residue.entry(node).or_default() += w.max(0.0) / total;
        queue.push_back(node);
    }
    let walkable = |i: u32| {
        let n = &graph.nodes[i as usize];
        !n.stop
            && (n.kind != NodeKind::Belief
                || (n.valid_from.is_none_or(|f| f <= at) && n.valid_to.is_none_or(|t| at < t))
                || intent == Intent::Evolution)
    };
    let mut edges = Vec::new();
    while let Some(u) = queue.pop_front() {
        let r = residue.get(&u).copied().unwrap_or(0.0);
        // No node can meet the push threshold below epsilon. Avoid rescanning
        // high-degree neighborhoods when a duplicate queue entry has no work.
        if r < EPSILON {
            continue;
        }
        edges.clear();
        edges.extend(
            graph.edges[u as usize]
                .iter()
                .filter(|e| walkable(e.to))
                .map(|e| {
                    (
                        e.to,
                        theta(intent, e.kind) * e.weight * graph.nodes[e.to as usize].trust,
                    )
                })
                .filter(|(_, w)| *w > 0.0),
        );
        let out: f32 = edges.iter().map(|(_, w)| w).sum();
        if r < EPSILON * out.max(1.0) {
            continue;
        }
        residue.insert(u, 0.0);
        *kept.entry(u).or_default() += rho * r;
        let flow = (1.0 - rho) * r;
        if out == 0.0 || graph.nodes[u as usize].stop {
            *kept.entry(u).or_default() += flow;
            continue;
        }
        for &(v, w) in &edges {
            *residue.entry(v).or_default() += flow * w / out;
            queue.push_back(v);
        }
    }
    if intent != Intent::Evolution {
        inhibit(graph, &mut kept, at);
    }
    kept
}

/// Within each slot, versions that do not hold at `at` keep only a fraction of their activation.
fn inhibit(graph: &Graph, activation: &mut HashMap<u32, f32>, at: DateTime<Utc>) {
    for (i, a) in activation.iter_mut() {
        let n = &graph.nodes[*i as usize];
        if n.kind == NodeKind::Belief && n.slot.is_some() {
            let holds = n.valid_from.is_none_or(|f| f <= at) && n.valid_to.is_none_or(|t| at < t);
            if !holds {
                *a *= INHIBITED;
            }
        }
    }
}

/// Picks the intent from the question's words when the caller did not say.
pub fn intent_in(query: &str) -> Intent {
    let q = query.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| q.contains(w));
    if has(&["why ", "why?", "reason", "rationale", "because"]) {
        Intent::Rationale
    } else if has(&["changed", "evolve", "history of", "over time", "how did", "timeline"]) {
        Intent::Evolution
    } else if has(&["related", "connect", "similar", "reminds", "associated"]) {
        Intent::Associative
    } else if has(&["when did", "conversation", "session", "talked about", "discussed"]) {
        Intent::Episode
    } else {
        Intent::Fact
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Node;
    use uuid::Uuid;

    fn node(g: &mut Graph, kind: NodeKind) -> u32 {
        g.node(Node {
            id: Uuid::now_v7(),
            kind,
            trust: 1.0,
            valid_from: None,
            valid_to: None,
            slot: None,
            stop: false,
        })
    }

    #[test]
    fn a_hub_spreads_thinly_and_a_rare_entity_passes_activation_on() {
        let mut g = Graph::default();
        let hub = node(&mut g, NodeKind::Entity);
        let rare = node(&mut g, NodeKind::Entity);
        let via_rare = node(&mut g, NodeKind::Belief);
        g.link(rare, via_rare, EdgeKind::About, 1.0);
        let fans: Vec<u32> = (0..50).map(|_| node(&mut g, NodeKind::Belief)).collect();
        for f in &fans {
            g.link(hub, *f, EdgeKind::About, 1.0);
        }
        let now = Utc::now();
        let from_rare = spread(&g, &[(rare, 1.0)], Intent::Fact, now);
        let from_hub = spread(&g, &[(hub, 1.0)], Intent::Fact, now);
        assert!(from_rare[&via_rare] > 10.0 * from_hub[&fans[0]]);
    }

    #[test]
    fn intent_decides_which_edges_conduct() {
        let mut g = Graph::default();
        let decision = node(&mut g, NodeKind::Belief);
        let reason = node(&mut g, NodeKind::Belief);
        let older = node(&mut g, NodeKind::Belief);
        g.link(decision, reason, EdgeKind::RationaleFor, 1.0);
        g.link(decision, older, EdgeKind::Supersedes, 1.0);
        let now = Utc::now();
        let why = spread(&g, &[(decision, 1.0)], Intent::Rationale, now);
        let how = spread(&g, &[(decision, 1.0)], Intent::Evolution, now);
        assert!(why[&reason] > why[&older]);
        assert!(how[&older] > how[&reason]);
        assert_eq!(intent_in("Why did we pick Postgres?"), Intent::Rationale);
        assert_eq!(intent_in("How did Heron's database change?"), Intent::Evolution);
    }

    #[test]
    fn associations_retrieve_cross_project_links_only_for_relevant_intent() {
        for question in [
            "Which projects are related?",
            "What connects these two apps?",
            "Find similar work",
        ] {
            let mut g = Graph::default();
            let seed = node(&mut g, NodeKind::Belief);
            let linked = node(&mut g, NodeKind::Belief);
            let unrelated = node(&mut g, NodeKind::Belief);
            g.link(seed, linked, EdgeKind::Associated, 1.);
            let results = spread(&g, &[(seed, 1.)], intent_in(question), Utc::now());
            assert!(results[&linked] > 0.);
            assert!(!results.contains_key(&unrelated));
            let facts = spread(&g, &[(seed, 1.)], Intent::Fact, Utc::now());
            assert_eq!(facts.get(&linked).copied().unwrap_or_default(), 0.);
        }
    }

    #[test]
    fn stop_nodes_are_not_walked_through() {
        let mut g = Graph::default();
        let a = node(&mut g, NodeKind::Belief);
        let owner = node(&mut g, NodeKind::Entity);
        let b = node(&mut g, NodeKind::Belief);
        g.link(a, owner, EdgeKind::About, 1.0);
        g.link(owner, b, EdgeKind::About, 1.0);
        g.nodes[owner as usize].stop = true;
        let act = spread(&g, &[(a, 1.0)], Intent::Associative, Utc::now());
        assert!(!act.contains_key(&b));
    }
}
