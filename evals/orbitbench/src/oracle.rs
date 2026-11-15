//! An oracle extractor: plays the connected AI, proposing exactly the world's facts.
//!
//! It takes real tasks from Orbit's extraction queue and answers each with the facts stated in
//! its turns, quoting the turn and copying values from it. The proposals go through the same
//! verification as any client's. Results measured this way isolate the memory layers (revision,
//! the slot channel, the grounding gate) from extraction quality, and are labelled as such.

use crate::{
    Corpus,
    world::{Fact, Origin, Slot},
};
use orbit_memory::{Act, ClaimProposal, EntityRef, Memory, Object, QuoteRef, Speaker};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// What the oracle did.
#[derive(Debug, Default)]
pub struct Report {
    pub tasks: usize,
    pub proposed: usize,
    pub accepted: usize,
    /// Rejections, with Orbit's reasons; should be empty.
    pub rejected: Vec<String>,
}

/// Works through the whole extraction queue.
pub async fn extract(memory: &Memory, corpus: &Corpus, ids: &HashMap<String, Uuid>) -> anyhow::Result<Report> {
    let facts_by_turn: HashMap<String, &Fact> = corpus
        .sessions
        .iter()
        .flat_map(|s| &s.turns)
        .filter_map(|t| {
            t.fact
                .map(|f| (format!("ev_{}", ids[&t.key].simple()), &corpus.world.facts[f]))
        })
        .collect();
    let text_of: HashMap<String, &str> = corpus
        .sessions
        .iter()
        .flat_map(|s| &s.turns)
        .map(|t| (format!("ev_{}", ids[&t.key].simple()), t.text.as_str()))
        .collect();
    let mut report = Report::default();
    while let Some(task) = memory.next_task("orbitbench-oracle").await? {
        report.tasks += 1;
        let proposals: Vec<ClaimProposal> = task
            .turns
            .iter()
            .filter_map(|t| {
                facts_by_turn
                    .get(&t.evidence_id)
                    .map(|f| propose(corpus, f, &t.evidence_id, text_of[&t.evidence_id]))
            })
            .collect();
        report.proposed += proposals.len();
        let result = memory
            .complete_task(&task.task_id, "orbitbench-oracle", &proposals, &[])
            .await?;
        report.accepted += result.accepted;
        report
            .rejected
            .extend(result.outcomes.into_iter().filter_map(|o| o.reason));
    }
    Ok(report)
}

/// What the consolidation oracle did.
#[derive(Debug, Default)]
pub struct Consolidation {
    pub tasks: usize,
    pub patterns: usize,
    pub coincidences: usize,
    /// Judgements Orbit refused, with its reasons; should be empty.
    pub rejected: Vec<String>,
}

/// Works through the consolidation queue playing the connected AI, changing nothing the other
/// suites measure: every pair is `unrelated` or `unsure` (no edge, no link), and an induction is
/// a `pattern` only when the world holds that tendency as a fact to infer.
pub async fn consolidate(memory: &Memory, corpus: &Corpus) -> anyhow::Result<Consolidation> {
    let tendencies: Vec<&str> = corpus
        .world
        .facts
        .iter()
        .filter(|f| f.origin == Origin::Inferred && f.slot == Slot::Database)
        .map(|f| f.value.as_str())
        .collect();
    let mut report = Consolidation::default();
    while let Some(task) = memory.next_consolidation("orbitbench-oracle").await? {
        report.tasks += 1;
        let judgments: Vec<orbit_memory::Judgment> = match task.kind.as_str() {
            "induce" => task
                .patterns
                .iter()
                .enumerate()
                .map(|(pair, p)| {
                    let pattern = p.choice == "database" && tendencies.contains(&p.value.as_str());
                    if pattern {
                        report.patterns += 1;
                    } else {
                        report.coincidences += 1;
                    }
                    orbit_memory::Judgment {
                        pair,
                        verdict: if pattern { "pattern" } else { "coincidence" }.into(),
                        statement: None,
                    }
                })
                .collect(),
            kind => (0..task.pairs.len())
                .map(|pair| orbit_memory::Judgment {
                    pair,
                    verdict: if kind == "associate" { "unrelated" } else { "unsure" }.into(),
                    statement: None,
                })
                .collect(),
        };
        let outcomes = memory
            .complete_consolidation(&task.task_id, "orbitbench-oracle", &judgments)
            .await?;
        report.rejected.extend(outcomes.into_iter().filter_map(|o| o.reason));
    }
    Ok(report)
}

pub(crate) fn propose(corpus: &Corpus, fact: &Fact, evidence_id: &str, text: &str) -> ClaimProposal {
    let entity = |name: &str, kind: &str| EntityRef {
        name: name.into(),
        kind: kind.into(),
    };
    let corrects = corpus
        .world
        .facts
        .iter()
        .any(|f| f.replaced_by == Some(fact.id) && f.corrected);
    let (subject, predicate, object, act, scope): (EntityRef, &str, Object, Act, Vec<(&str, &str)>) = match fact.slot {
        Slot::Database => (
            entity(&fact.subject, "project"),
            "database",
            Object::Entity(entity(&fact.value, "technology")),
            Act::Decide,
            vec![],
        ),
        Slot::Language => (
            entity(&fact.subject, "project"),
            "language",
            Object::Entity(entity(&fact.value, "technology")),
            Act::Assert,
            vec![],
        ),
        Slot::Hosting => (
            entity(&fact.subject, "project"),
            "hosting",
            Object::Entity(entity(&fact.value, "technology")),
            Act::Decide,
            vec![],
        ),
        Slot::RateLimit => {
            let act = if corrects { Act::Correct } else { Act::Assert };
            (
                entity(&fact.subject, "project"),
                "rate_limit",
                Object::Value(fact.value.clone()),
                act,
                vec![],
            )
        }
        Slot::DeployProd => (
            entity(&fact.subject, "project"),
            "deploy_command",
            Object::Value(fact.value.clone()),
            Act::Assert,
            vec![("environment", "production")],
        ),
        Slot::DeployStaging => (
            entity(&fact.subject, "project"),
            "deploy_command",
            Object::Value(fact.value.clone()),
            Act::Propose,
            vec![("environment", "staging")],
        ),
        Slot::Pin => (
            entity(&fact.subject, "project"),
            "pinned_version",
            Object::Value(fact.value.clone()),
            Act::Decide,
            vec![("library", fact.scope.as_str())],
        ),
        Slot::Lead => (
            entity(&fact.subject, "project"),
            "lead",
            Object::Entity(entity(&fact.value, "person")),
            Act::Assert,
            vec![],
        ),
        Slot::DependsOn => (
            entity(&fact.subject, "project"),
            "depends_on",
            Object::Entity(entity(&fact.value, "service")),
            Act::Assert,
            vec![],
        ),
        Slot::ServiceLimit => (
            entity(&fact.subject, "service"),
            "request_cap",
            Object::Value(fact.value.clone()),
            Act::Assert,
            vec![],
        ),
        Slot::Reason => (
            entity(&fact.subject, "project"),
            "chose_because",
            Object::Value(fact.value.clone()),
            Act::Assert,
            vec![("about", "database")],
        ),
        Slot::Rejected => (
            entity(&fact.subject, "project"),
            "rejected_option",
            Object::Entity(entity(&fact.value, "technology")),
            Act::Reject,
            vec![("about", "database")],
        ),
        Slot::PreferredLanguage => (
            entity("owner", "self"),
            "preferred_language",
            Object::Entity(entity(&fact.value, "technology")),
            Act::Prefer,
            vec![("area", fact.scope.as_str())],
        ),
    };
    let (speaker, act) = match fact.origin {
        Origin::Proposed => (Speaker::Assistant, Act::Propose),
        Origin::Reported => (Speaker::Assistant, Act::Report),
        Origin::Observed => (Speaker::Tool, Act::Assert),
        _ => (Speaker::User, act),
    };
    ClaimProposal {
        speaker,
        act,
        subject,
        predicate: predicate.into(),
        object,
        negated: false,
        scope: scope
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        quotes: vec![QuoteRef {
            evidence_id: evidence_id.into(),
            text: text.into(),
        }],
        referenced: vec![],
    }
}
