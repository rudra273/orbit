//! The graph itself: typed nodes and typed, weighted edges, held in memory.

use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Entity,
    Belief,
    Evidence,
}

/// Edge types of [05 §8](../../../docs/architecture/05-memory-model.md); every edge is walked both ways.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// A belief and the entities it is about.
    About,
    /// A belief and the evidence that supports it.
    SupportedBy,
    /// A version and the version it replaced (supersedes, corrects, overrides).
    Supersedes,
    /// A version and the one it refined or narrowed (refines, specialises, generalises).
    Refines,
    /// A decision and its reason.
    RationaleFor,
    /// A decision and an option considered instead.
    AlternativeTo,
    /// A turn and the next turn of the same conversation.
    Next,
    /// Inferred association, from consolidation.
    Associated,
    /// Two entities judged to name the same thing.
    SameAs,
}

pub const EDGE_KINDS: [EdgeKind; 9] = [
    EdgeKind::About,
    EdgeKind::SupportedBy,
    EdgeKind::Supersedes,
    EdgeKind::Refines,
    EdgeKind::RationaleFor,
    EdgeKind::AlternativeTo,
    EdgeKind::Next,
    EdgeKind::Associated,
    EdgeKind::SameAs,
];

#[derive(Clone, Debug)]
pub struct Node {
    pub id: Uuid,
    pub kind: NodeKind,
    /// How well this node conducts activation, from its integrity: `0.0..=1.0`.
    pub trust: f32,
    /// For a belief: when it held in the world.
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_to: Option<DateTime<Utc>>,
    /// For a belief: its slot, for lateral inhibition between versions.
    pub slot: Option<String>,
    /// Never walked through: the owner's own node, and hubs above the degree limit.
    pub stop: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Edge {
    pub to: u32,
    pub kind: EdgeKind,
    pub weight: f32,
}

/// Nodes above this degree are not walked through: they would spread activation everywhere.
pub const HUB_DEGREE: usize = 400;

#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Vec<Edge>>,
    index: HashMap<Uuid, u32>,
}

impl Graph {
    pub fn node(&mut self, node: Node) -> u32 {
        if let Some(&i) = self.index.get(&node.id) {
            return i;
        }
        let i = self.nodes.len() as u32;
        self.index.insert(node.id, i);
        self.nodes.push(node);
        self.edges.push(Vec::new());
        i
    }

    pub fn get(&self, id: Uuid) -> Option<u32> {
        self.index.get(&id).copied()
    }

    /// Adds an edge both ways, once.
    pub fn link(&mut self, a: u32, b: u32, kind: EdgeKind, weight: f32) {
        if a == b || self.edges[a as usize].iter().any(|e| e.to == b && e.kind == kind) {
            return;
        }
        self.edges[a as usize].push(Edge { to: b, kind, weight });
        self.edges[b as usize].push(Edge { to: a, kind, weight });
    }

    /// Marks hubs as stop nodes. Call once the graph is complete.
    pub fn mark_hubs(&mut self) {
        for (i, edges) in self.edges.iter().enumerate() {
            if edges.len() > HUB_DEGREE {
                self.nodes[i].stop = true;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.iter().map(Vec::len).sum::<usize>() / 2
    }
}
