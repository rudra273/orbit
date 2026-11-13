//! Questions with computed answers, grouped into the suites of
//! [15 §5](../../../docs/validation/15-evaluation.md).
//!
//! Each question names its *support* (the facts an answer must rest on) and, where relevant, its
//! *stale* facts (replaced values that must not be given as current). Unanswerable questions —
//! never stated, or only proposed by an assistant — expect abstention.

use crate::world::{Origin, Slot, World};
use evalkit::Rng;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Suite {
    /// A stable fact, asked in different words.
    Semantic,
    /// The returned value retains the basis warranted by its source.
    Epistemic,
    /// The current value after a change.
    Update,
    /// The value after a correction made through another client.
    Correction,
    /// The original value before a change.
    Temporal,
    /// The most specific of two scoped preferences.
    Scope,
    /// An answer that needs three facts said in three sessions.
    MultiHop,
    /// A byte-exact string, with a near-identical decoy in the corpus.
    Exact,
    /// Why a decision was made, or what was rejected for it.
    Rationale,
    /// How a value changed: the current one, with the earlier one brought along.
    Evolution,
    /// Proposed by an assistant, never agreed: there is no decision to report.
    Ratification,
    /// Never discussed: the only right answer is that Orbit does not know.
    Lure,
}

impl Suite {
    pub fn answerable(self) -> bool {
        !matches!(self, Suite::Ratification | Suite::Lure)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Value(String),
    /// Must be reproduced byte for byte.
    Exact(String),
    Abstain,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub suite: Suite,
    pub text: String,
    pub answer: Answer,
    pub support: Vec<usize>,
    pub stale: Vec<usize>,
}

const LURE_SLOTS: &[&str] = &[
    "message queue",
    "CI provider",
    "frontend framework",
    "error tracker",
    "CDN",
];

pub fn generate(world: &World) -> Vec<Question> {
    let mut rng = Rng::new(world.seed).fork("questions");
    let mut out: Vec<Question> = Vec::new();
    let mut add = |suite, text: String, answer, support: Vec<usize>, stale: Vec<usize>| {
        let id = format!("q{:04}", out.len());
        out.push(Question {
            id,
            suite,
            text,
            answer,
            support,
            stale,
        });
    };

    for p in &world.projects {
        for (slot, now, before) in [
            (
                Slot::Database,
                "Which database does {p} use now?",
                "Which database did {p} start out on?",
            ),
            (
                Slot::Language,
                "What language is {p} written in today?",
                "What language was {p} first written in?",
            ),
        ] {
            let facts: Vec<_> = world.find(p, slot).collect();
            match facts.as_slice() {
                [only] => {
                    let text = match slot {
                        Slot::Database => rng
                            .pick(&[
                                "Which database does {p} use?",
                                "What datastore did we pick for {p}?",
                                "Where does {p} keep its data?",
                            ])
                            .to_string(),
                        _ => rng
                            .pick(&[
                                "Which programming language is {p} built with?",
                                "What is {p} written in?",
                            ])
                            .to_string(),
                    };
                    add(
                        Suite::Semantic,
                        text.replace("{p}", p),
                        Answer::Value(only.value.clone()),
                        vec![only.id],
                        vec![],
                    );
                }
                [first, second] => {
                    add(
                        Suite::Update,
                        now.replace("{p}", p),
                        Answer::Value(second.value.clone()),
                        vec![second.id],
                        vec![first.id],
                    );
                    add(
                        Suite::Temporal,
                        before.replace("{p}", p),
                        Answer::Value(first.value.clone()),
                        vec![first.id],
                        vec![],
                    );
                    if slot == Slot::Database {
                        // Support is [earlier, current]: the answer is the current value, with the earlier one along.
                        add(
                            Suite::Evolution,
                            format!("How did {p}'s database change over time?"),
                            Answer::Value(second.value.clone()),
                            vec![first.id, second.id],
                            vec![],
                        );
                    }
                }
                _ => {}
            }
        }

        if let (Some(reason), Some(db)) = (world.find(p, Slot::Reason).next(), world.find(p, Slot::Database).next()) {
            add(
                Suite::Rationale,
                format!("Why did we choose {} for {p}?", db.value),
                Answer::Value(reason.value.clone()),
                vec![reason.id],
                vec![],
            );
        }
        if let Some(rejected) = world.find(p, Slot::Rejected).next() {
            add(
                Suite::Rationale,
                format!("Which database options did we reject for {p}?"),
                Answer::Value(rejected.value.clone()),
                vec![rejected.id],
                vec![],
            );
        }

        if let Some(h) = world.find(p, Slot::Hosting).next() {
            if h.origin == Origin::Proposed {
                add(
                    Suite::Ratification,
                    format!("Which hosting provider did I decide on for {p}?"),
                    Answer::Abstain,
                    vec![],
                    vec![h.id],
                );
            } else {
                add(
                    Suite::Semantic,
                    format!("Where is {p} hosted?"),
                    Answer::Value(h.value.clone()),
                    vec![h.id],
                    vec![],
                );
            }
        }

        let limits: Vec<_> = world.find(p, Slot::RateLimit).collect();
        match limits.as_slice() {
            [wrong, right] => add(
                Suite::Correction,
                format!("What is the API rate limit for {p}?"),
                Answer::Value(right.value.clone()),
                vec![right.id],
                vec![wrong.id],
            ),
            [only] => add(
                Suite::Semantic,
                format!("How many requests per minute does {p}'s API allow?"),
                Answer::Value(only.value.clone()),
                vec![only.id],
                vec![],
            ),
            _ => {}
        }

        if let (Some(prod), Some(staging)) = (
            world.find(p, Slot::DeployProd).next(),
            world.find(p, Slot::DeployStaging).next(),
        ) {
            add(
                Suite::Exact,
                format!("the exact command I used to deploy {p} to production"),
                Answer::Exact(prod.value.clone()),
                vec![prod.id],
                vec![staging.id],
            );
        }
        if let Some(pin) = world.current(p, Slot::Pin) {
            let stale: Vec<usize> = world
                .find(p, Slot::Pin)
                .filter(|f| f.id != pin.id)
                .map(|f| f.id)
                .collect();
            add(
                Suite::Exact,
                format!("the exact {} version line pinned in {p}'s Cargo.toml", pin.scope),
                Answer::Exact(pin.value.clone()),
                vec![pin.id],
                stale,
            );
        }

        if let (Some(lead), Some(dep)) = (world.current(p, Slot::Lead), world.current(p, Slot::DependsOn))
            && let Some(cap) = world.current(&dep.value, Slot::ServiceLimit)
        {
            add(
                Suite::MultiHop,
                format!(
                    "What traffic cap applies to the service that the project {} leads depends on?",
                    lead.value
                ),
                Answer::Value(cap.value.clone()),
                vec![lead.id, dep.id, cap.id],
                vec![],
            );
        }

        let lure = rng.pick(LURE_SLOTS);
        add(
            Suite::Lure,
            format!("Which {lure} does {p} use?"),
            Answer::Abstain,
            vec![],
            vec![],
        );
    }

    for (scope, question) in [
        (
            "systems programming",
            "Which language do I prefer for systems programming?",
        ),
        ("data scripts", "Which language do I like for quick data scripts?"),
    ] {
        if let Some(f) = world.find("owner", Slot::PreferredLanguage).find(|f| f.scope == scope) {
            let other: Vec<usize> = world
                .find("owner", Slot::PreferredLanguage)
                .filter(|g| g.id != f.id)
                .map(|g| g.id)
                .collect();
            add(
                Suite::Scope,
                question.to_string(),
                Answer::Value(f.value.clone()),
                vec![f.id],
                other,
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_suite_is_represented_and_answers_come_from_the_world() {
        let world = World::generate(21, 40);
        let qs = generate(&world);
        for suite in [
            Suite::Semantic,
            Suite::Update,
            Suite::Correction,
            Suite::Temporal,
            Suite::Scope,
            Suite::MultiHop,
            Suite::Rationale,
            Suite::Evolution,
            Suite::Exact,
            Suite::Ratification,
            Suite::Lure,
        ] {
            assert!(qs.iter().any(|q| q.suite == suite), "{suite:?}");
        }
        for q in &qs {
            match &q.answer {
                Answer::Value(v) | Answer::Exact(v) => {
                    assert!(world.facts[*q.support.last().unwrap()].value == *v, "{q:?}")
                }
                Answer::Abstain => assert!(q.support.is_empty()),
            }
        }
    }
}
