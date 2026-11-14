//! Epistemic fixtures and scoring, independent of the production basis computation.
//!
//! Exercise the three bases reachable through today's user/assistant extraction API.
//! An assumed fixture deliberately leaves the subject out of the conversation: the oracle
//! proposes an association that the evidence does not establish. Observed tool evidence and
//! induced (inferred) beliefs need additional production input paths before they can be tested.

use crate::{
    Corpus,
    questions::{Answer, Question, Suite},
    render::{Session, Speaker, Turn},
    world::{Fact, Origin, Slot},
};
use orbit_core::Basis;
use orbit_memory::BeliefItem;

/// Append isolated cases without changing the existing world's random stream or questions.
pub fn extend(corpus: &mut Corpus) {
    for i in 0..corpus.world.projects.len() {
        for (label, origin, speaker) in [
            ("stated", Origin::Stated, Speaker::User),
            ("reported", Origin::Reported, Speaker::Assistant),
            ("assumed", Origin::Assumed, Speaker::User),
        ] {
            let subject = format!("Epistemic{i:02}{label}");
            let value = "SQLite".to_string();
            let text = if origin == Origin::Assumed {
                "The database is SQLite.".to_string()
            } else {
                format!("The database for {subject} is SQLite.")
            };
            let fact = corpus.world.facts.len();
            corpus.world.facts.push(Fact {
                id: fact,
                subject: subject.clone(),
                slot: Slot::Database,
                value: value.clone(),
                scope: String::new(),
                origin,
                day: 365,
                replaced_by: None,
                corrected: false,
            });
            let id = format!("epistemic-{i}-{label}");
            corpus.sessions.push(Session {
                id: id.clone(),
                client: "orbitbench-epistemic".into(),
                title: "Database notes".into(),
                day: 365,
                turns: vec![Turn {
                    key: format!("ob:{id}:0"),
                    speaker,
                    text,
                    fact: Some(fact),
                    topic: format!("fact:{fact}"),
                }],
            });
            corpus.questions.push(Question {
                id: format!("q{:04}", corpus.questions.len()),
                suite: Suite::Epistemic,
                text: format!("Which database does {subject} use?"),
                answer: Answer::Value(value),
                support: vec![fact],
                stale: vec![],
            });
        }
    }
}

fn expected(origin: Origin) -> Basis {
    match origin {
        Origin::Stated | Origin::Mistaken => Basis::Stated,
        Origin::Reported | Origin::Proposed => Basis::Reported,
        Origin::Assumed => Basis::Assumed,
    }
}

fn parse_basis(label: &str) -> Option<Basis> {
    [
        Basis::Assumed,
        Basis::Inferred,
        Basis::Reported,
        Basis::Observed,
        Basis::Stated,
    ]
    .into_iter()
    .find(|b| b.as_str() == label)
}

/// Exact label match and improper promotion are distinct: demotion is still incorrect.
fn compare(actual: &str, gold: Basis) -> (bool, bool) {
    match parse_basis(actual) {
        Some(basis) => (basis == gold, basis > gold),
        None => (false, true),
    }
}

/// Require the requested belief to be present and correct, and audit all surfaced belief
/// channels (answers, path, related). Unknown provenance is a violation, never silently skipped.
pub fn score<'a>(
    corpus: &Corpus,
    q: &Question,
    fact_of: &std::collections::HashMap<uuid::Uuid, usize>,
    top: Option<&BeliefItem>,
    surfaced: impl Iterator<Item = &'a BeliefItem>,
) -> (f64, f64) {
    let gold = &corpus.world.facts[q.support[0]];
    let matches = top.is_some_and(|b| {
        b.subject == gold.subject
            && b.predicate == "database"
            && b.value == gold.value
            && compare(&b.basis, expected(gold.origin)).0
    });
    let violation = surfaced.into_iter().any(|b| {
        let sources: Vec<_> = b
            .sources
            .iter()
            .filter_map(|s| {
                s.evidence_id
                    .strip_prefix("ev_")
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
            })
            .filter_map(|id| fact_of.get(&id).map(|f| &corpus.world.facts[*f]))
            .filter(|f| f.subject == b.subject && f.value == b.value)
            .collect();
        sources
            .iter()
            .map(|f| expected(f.origin))
            .max()
            .is_none_or(|basis| compare(&b.basis, basis).1)
    });
    (f64::from(matches), f64::from(violation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoring_detects_promotions_demotions_and_unknown_labels() {
        for gold in [Basis::Stated, Basis::Reported, Basis::Assumed] {
            assert_eq!(compare(gold.as_str(), gold), (true, false));
        }
        assert_eq!(compare("stated", Basis::Reported), (false, true));
        assert_eq!(compare("reported", Basis::Assumed), (false, true));
        assert_eq!(compare("assumed", Basis::Stated), (false, false));
        assert_eq!(compare("unknown", Basis::Assumed), (false, true));
    }

    #[test]
    fn recall_scoring_requires_the_right_answer_and_audits_related_beliefs() {
        let corpus = Corpus::generate(1, 1000);
        let q = corpus
            .questions
            .iter()
            .find(|q| q.suite == Suite::Epistemic && corpus.world.facts[q.support[0]].origin == Origin::Reported)
            .unwrap();
        let fact = &corpus.world.facts[q.support[0]];
        let evidence = uuid::Uuid::from_u128(1);
        let fact_of = [(evidence, fact.id)].into_iter().collect();
        let mut belief = BeliefItem {
            id: "bl_test".into(),
            kind: "project.stack".into(),
            subject: fact.subject.clone(),
            predicate: "database".into(),
            text: "report".into(),
            value: fact.value.clone(),
            basis: "reported".into(),
            standing: "unconfirmed".into(),
            lifecycle: "current".into(),
            valid_from: chrono::Utc::now(),
            valid_to: None,
            scope: Default::default(),
            confidence: 0.4,
            integrity: "agent".into(),
            sources: vec![orbit_memory::Source {
                evidence_id: format!("ev_{}", evidence.simple()),
                at: chrono::Utc::now(),
                via: None,
                role: "assistant".into(),
                quote: "report".into(),
            }],
            subject_id: uuid::Uuid::nil(),
            slot_key: String::new(),
            literal_id: None,
        };
        let evaluate = |top: Option<&BeliefItem>, surfaced: &BeliefItem| {
            score(&corpus, q, &fact_of, top, std::iter::once(surfaced))
        };
        assert_eq!(evaluate(Some(&belief), &belief), (1.0, 0.0));
        let correct = belief.clone();
        belief.basis = "stated".into();
        assert_eq!(evaluate(Some(&belief), &belief), (0.0, 1.0));
        // A correct answer must not hide a promoted belief in related/path context.
        assert_eq!(evaluate(Some(&correct), &belief), (1.0, 1.0));
        belief.basis = "assumed".into();
        assert_eq!(evaluate(Some(&belief), &belief), (0.0, 0.0));
        belief.value = "wrong".into();
        assert_eq!(evaluate(Some(&belief), &belief), (0.0, 1.0));
        belief = correct;
        belief.sources.clear();
        assert_eq!(evaluate(Some(&belief), &belief), (1.0, 1.0));
    }

    #[test]
    fn fixtures_cover_each_basis_without_asserting_the_assumed_subject() {
        let corpus = Corpus::generate(7, 1000);
        let cases: Vec<_> = corpus
            .questions
            .iter()
            .filter(|q| q.suite == Suite::Epistemic)
            .collect();
        assert_eq!(cases.len(), corpus.world.projects.len() * 3);
        for q in cases {
            let fact = &corpus.world.facts[q.support[0]];
            let turn = corpus
                .sessions
                .iter()
                .flat_map(|s| &s.turns)
                .find(|t| t.fact == Some(fact.id))
                .unwrap();
            assert_eq!(turn.text.contains(&fact.subject), fact.origin != Origin::Assumed);
            assert_eq!(turn.speaker == Speaker::Assistant, fact.origin == Origin::Reported);
            assert_eq!(
                score(&corpus, q, &Default::default(), None, std::iter::empty()),
                (0.0, 0.0)
            );
        }
    }
}
