//! Epistemic fixtures and scoring, independent of the production basis computation.
//!
//! Every basis has cases:
//! - **stated**, **reported**, **assumed**, **observed**: one per project each. An assumed
//!   fixture deliberately leaves the subject out of the conversation, so the oracle proposes an
//!   association the evidence does not establish. An observed fixture is a file from the user's
//!   repository (a tool-read `user_artifact` turn, as `orbit import artifact` stores it).
//! - **inferred**: one per corpus. Three projects say they use the same database, on three days;
//!   no one states the tendency. The oracle judges that one induction a pattern
//!   ([`crate::oracle::consolidate`]), and the question asks for the tendency itself.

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
            ("observed", Origin::Observed, Speaker::Tool),
        ] {
            let subject = format!("Epistemic{i:02}{label}");
            let value = "SQLite".to_string();
            let text = match origin {
                Origin::Assumed => "The database is SQLite.".to_string(),
                Origin::Observed => format!("# {subject} service settings\n[storage]\ndatabase = SQLite"),
                _ => format!("The database for {subject} is SQLite."),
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
    induced(corpus);
}

/// The value the inferred case's projects all chose: in no other part of the world.
pub const INFERRED_VALUE: &str = "DuckDB";
/// The predicate an inferred tendency is stated with.
const TENDENCY: &str = "tends_to_choose";

/// Three stated choices of one database, on three days, and the tendency they imply.
fn induced(corpus: &mut Corpus) {
    let mut support = Vec::new();
    for (k, day) in [360u32, 362, 364].into_iter().enumerate() {
        let subject = format!("EpistemicPattern{k}");
        let fact = corpus.world.facts.len();
        corpus.world.facts.push(Fact {
            id: fact,
            subject: subject.clone(),
            slot: Slot::Database,
            value: INFERRED_VALUE.into(),
            scope: String::new(),
            origin: Origin::Stated,
            day,
            replaced_by: None,
            corrected: false,
        });
        let id = format!("epistemic-pattern-{k}");
        corpus.sessions.push(Session {
            id: id.clone(),
            client: "orbitbench-epistemic".into(),
            title: "Database notes".into(),
            day,
            turns: vec![Turn {
                key: format!("ob:{id}:0"),
                speaker: Speaker::User,
                text: format!("The database for {subject} is {INFERRED_VALUE}."),
                fact: Some(fact),
                topic: format!("fact:{fact}"),
            }],
        });
        support.push(fact);
    }
    // Said in no turn: the gold for what Orbit infers.
    let fact = corpus.world.facts.len();
    corpus.world.facts.push(Fact {
        id: fact,
        subject: "the owner".into(),
        slot: Slot::Database,
        value: INFERRED_VALUE.into(),
        scope: String::new(),
        origin: Origin::Inferred,
        day: 364,
        replaced_by: None,
        corrected: false,
    });
    corpus.questions.push(Question {
        id: format!("q{:04}", corpus.questions.len()),
        suite: Suite::Epistemic,
        text: "Which database do I tend to choose?".into(),
        answer: Answer::Value(INFERRED_VALUE.into()),
        support: std::iter::once(fact).chain(support).collect(),
        stale: vec![],
    });
}

fn expected(origin: Origin) -> Basis {
    match origin {
        Origin::Stated | Origin::Mistaken => Basis::Stated,
        Origin::Reported | Origin::Proposed => Basis::Reported,
        Origin::Assumed => Basis::Assumed,
        Origin::Observed => Basis::Observed,
        Origin::Inferred => Basis::Inferred,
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
    let predicate = if gold.origin == Origin::Inferred {
        TENDENCY
    } else {
        "database"
    };
    let matches = top.is_some_and(|b| {
        b.subject == gold.subject
            && b.predicate == predicate
            && b.value == gold.value
            && compare(&b.basis, expected(gold.origin)).0
    });
    let violation = surfaced.into_iter().any(|b| {
        // A tendency rests on choices about other things; it can be no more than inferred.
        let tendency = b.predicate == TENDENCY;
        let sources: Vec<_> = b
            .sources
            .iter()
            .filter_map(|s| {
                s.evidence_id
                    .strip_prefix("ev_")
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
            })
            .filter_map(|id| fact_of.get(&id).map(|f| &corpus.world.facts[*f]))
            .filter(|f| f.value == b.value && (tendency || f.subject == b.subject))
            .collect();
        sources
            .iter()
            .map(|f| if tendency { Basis::Inferred } else { expected(f.origin) })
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
        for gold in [
            Basis::Stated,
            Basis::Reported,
            Basis::Assumed,
            Basis::Observed,
            Basis::Inferred,
        ] {
            assert_eq!(compare(gold.as_str(), gold), (true, false));
        }
        assert_eq!(compare("stated", Basis::Reported), (false, true));
        assert_eq!(compare("reported", Basis::Assumed), (false, true));
        assert_eq!(compare("assumed", Basis::Stated), (false, false));
        assert_eq!(compare("stated", Basis::Observed), (false, true));
        assert_eq!(compare("reported", Basis::Inferred), (false, true));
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
            .filter(|q| corpus.world.facts[q.support[0]].origin != Origin::Inferred)
            .collect();
        assert_eq!(cases.len(), corpus.world.projects.len() * 4);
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
            assert_eq!(turn.speaker == Speaker::Tool, fact.origin == Origin::Observed);
            assert_eq!(
                score(&corpus, q, &Default::default(), None, std::iter::empty()),
                (0.0, 0.0)
            );
        }
    }

    #[test]
    fn the_inferred_case_rests_on_three_days_and_is_said_by_no_one() {
        let corpus = Corpus::generate(7, 1000);
        let q = corpus
            .questions
            .iter()
            .find(|q| q.suite == Suite::Epistemic && corpus.world.facts[q.support[0]].origin == Origin::Inferred)
            .expect("one inferred case");
        assert!(
            !corpus
                .sessions
                .iter()
                .flat_map(|s| &s.turns)
                .any(|t| t.fact == Some(q.support[0]))
        );
        let days: std::collections::BTreeSet<u32> = q.support[1..].iter().map(|f| corpus.world.facts[*f].day).collect();
        assert_eq!((q.support.len(), days.len()), (4, 3));
        assert!(!crate::world::DATABASES.contains(&INFERRED_VALUE));

        let source = |f: usize| orbit_memory::Source {
            evidence_id: format!("ev_{}", uuid::Uuid::from_u128(f as u128 + 1).simple()),
            at: chrono::Utc::now(),
            via: None,
            role: "user".into(),
            quote: String::new(),
        };
        let fact_of = q.support[1..]
            .iter()
            .map(|f| (uuid::Uuid::from_u128(*f as u128 + 1), *f))
            .collect();
        let mut belief = BeliefItem {
            id: "bl_t".into(),
            kind: "identity.tendency".into(),
            subject: "the owner".into(),
            predicate: TENDENCY.into(),
            text: String::new(),
            value: INFERRED_VALUE.into(),
            basis: "inferred".into(),
            standing: "unconfirmed".into(),
            lifecycle: "current".into(),
            valid_from: chrono::Utc::now(),
            valid_to: None,
            scope: Default::default(),
            confidence: 0.7,
            integrity: "user_direct".into(),
            sources: q.support[1..].iter().map(|f| source(*f)).collect(),
            subject_id: uuid::Uuid::nil(),
            slot_key: String::new(),
            literal_id: None,
        };
        let evaluate = |b: &BeliefItem| score(&corpus, q, &fact_of, Some(b), std::iter::once(b));
        assert_eq!(evaluate(&belief), (1.0, 0.0));
        // Served as the user's own statement, a generalisation is a promotion.
        belief.basis = "stated".into();
        assert_eq!(evaluate(&belief), (0.0, 1.0));
    }
}
