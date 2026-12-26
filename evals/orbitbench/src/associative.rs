//! Offline, paired evaluation of the walk, isolated from extraction and database latency.
use chrono::{TimeZone, Utc};
use orbit_graph::{EdgeKind, Graph, Intent, NodeKind, graph::Node, spread};
use serde::Serialize;
use std::time::Instant;
use uuid::Uuid;

#[derive(Serialize)]
pub struct Report {
    cases: usize,
    top_one: usize,
    without_links: usize,
    false_links: usize,
    stale_hits: usize,
    p50_microseconds: u128,
    p95_microseconds: u128,
}

fn add(g: &mut Graph, kind: NodeKind) -> u32 {
    g.node(Node {
        id: Uuid::from_u128(g.len() as u128 + 1),
        kind,
        trust: 1.,
        valid_from: None,
        valid_to: None,
        slot: None,
        stop: false,
    })
}

pub fn evaluate() -> Report {
    let at = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    let mut times = vec![];
    let mut r = Report {
        cases: 0,
        top_one: 0,
        without_links: 0,
        false_links: 0,
        stale_hits: 0,
        p50_microseconds: 0,
        p95_microseconds: 0,
    };
    for degree in [8, 32, 128, 512] {
        let mut graph = Graph::default();
        let hub = add(&mut graph, NodeKind::Entity);
        let projects: Vec<_> = (0..degree)
            .map(|_| {
                let p = add(&mut graph, NodeKind::Belief);
                graph.link(p, hub, EdgeKind::About, 1.);
                p
            })
            .collect();
        graph.mark_hubs();
        let pairs: Vec<_> = projects
            .as_chunks::<2>()
            .0
            .iter()
            .take(64)
            .map(|p| (p[0], p[1]))
            .collect();
        for &(seed, target) in &pairs {
            let base = spread(&graph, &[(seed, 1.)], Intent::Associative, at);
            if unique_top(&graph, &base, seed, target) {
                r.without_links += 1;
            }
        }
        for &(seed, target) in &pairs {
            graph.link(seed, target, EdgeKind::Associated, 1.);
            let expired = add(&mut graph, NodeKind::Belief);
            graph.nodes[expired as usize].valid_to = Some(at);
            graph.link(seed, expired, EdgeKind::Associated, 2.);
        }
        for &(seed, target) in &pairs {
            let start = Instant::now();
            let scores = spread(&graph, &[(seed, 1.)], Intent::Associative, at);
            times.push(start.elapsed().as_micros());
            r.cases += 1;
            if unique_top(&graph, &scores, seed, target) {
                r.top_one += 1;
            }
            if scores.keys().any(|id| graph.nodes[*id as usize].valid_to.is_some()) {
                r.stale_hits += 1;
            }
            let fact = spread(&graph, &[(seed, 1.)], Intent::Fact, at);
            if unique_top(&graph, &fact, seed, target) {
                r.false_links += 1;
            }
        }
    }
    times.sort_unstable();
    r.p50_microseconds = times[times.len() / 2];
    r.p95_microseconds = times[times.len() * 95 / 100];
    r
}

// Entity nodes propagate activation but are excluded by Recall::related.
fn unique_top(graph: &Graph, scores: &std::collections::HashMap<u32, f32>, seed: u32, target: u32) -> bool {
    scores.get(&target).is_some_and(|score| {
        *score > 0.
            && scores.iter().all(|(&id, v)| {
                id == seed || id == target || graph.nodes[id as usize].kind == NodeKind::Entity || v < score
            })
    })
}
#[test]
fn paired_associations() {
    let r = evaluate();
    assert_eq!(r.cases, 148);
    assert_eq!(r.top_one, r.cases);
    assert_eq!((r.without_links, r.false_links, r.stale_hits), (0, 0, 0));
}
