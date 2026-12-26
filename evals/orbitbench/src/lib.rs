//! OrbitBench: a generated world, rendered as conversations, with questions whose answers are
//! computed rather than judged ([15 §6](../../../docs/validation/15-evaluation.md)).
//!
//! - [`world`]: projects, people and services as typed, dated facts.
//! - [`render`]: the world as multi-client conversations padded with distractors.
//! - [`questions`]: suites of questions with exact answers, support and stale facts.
//! - [`load`]: the corpus into a fresh brain; [`oracle`]: gold claims through the extraction
//!   queue; [`score`]: Orbit's recall against the answers.
//! - [`formation`]: segmentation and salience against the corpus's topics and facts.

pub mod associative;
pub mod database;
pub mod epistemic;
pub mod extraction;
pub mod formation;
pub mod load;
pub mod oracle;
pub mod questions;
pub mod render;
pub mod score;
pub mod world;

use serde::{Deserialize, Serialize};

/// Everything a run needs, generated from a seed and a size.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Corpus {
    pub world: world::World,
    pub sessions: Vec<render::Session>,
    pub questions: Vec<questions::Question>,
}

impl Corpus {
    /// About one project per 8,000 tokens, between 6 and 60; filler makes up the rest.
    pub fn generate(seed: u64, target_tokens: usize) -> Self {
        let projects = (target_tokens / 8_000).clamp(6, 60);
        let world = world::World::generate(seed, projects);
        let sessions = render::render(&world, target_tokens);
        let questions = questions::generate(&world);
        let mut corpus = Self {
            world,
            sessions,
            questions,
        };
        epistemic::extend(&mut corpus);
        corpus
    }

    pub fn tokens(&self) -> usize {
        render::tokens(&self.sessions)
    }

    /// Turn keys that state each fact.
    pub fn fact_turns(&self) -> std::collections::HashMap<usize, String> {
        self.sessions
            .iter()
            .flat_map(|s| &s.turns)
            .filter_map(|t| t.fact.map(|f| (f, t.key.clone())))
            .collect()
    }
}
