//! The slot channel: answering from beliefs instead of hoping an embedding lands near the right
//! sentence ([08 §4](../../../docs/architecture/08-retrieval.md)).
//!
//! 1. **Entities** named in the question, by alias; first-person words name the owner.
//! 2. **Predicates**, by cue words from the catalogue. When several match, the target is the
//!    first one said about a kind of thing the question names ("which *language* do *I* *prefer*"
//!    is the owner's preference, not a project's language); when none fits, as in a chained
//!    question ("what *cap* applies to the service that Asha's project depends on"), the first
//!    named is the target and the rest describe the path to it.
//! 3. **Time**: "originally", "at first", "start out" ask for the first value; an explicit
//!    `as_of` asks for the value then; otherwise, what holds now.
//! 4. **Hops**: for a chained question only — the target is not said about anything named —
//!    follow current beliefs to neighbouring entities, at most twice (person → project → service).
//! 5. **Scope**: versions whose scope the question names come first, then general ones; versions
//!    scoped to something else are dropped when a better fit exists.
//!
//! Grammar-based and deterministic: no model runs on this path.

use chrono::{DateTime, Utc};
use orbit_memory::{BeliefItem, Memory, MemoryError, Source, When, catalog};
use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

const MAX_HOPS: usize = 2;
const FIRST_CUES: &[&str] = &[
    "originally",
    "original",
    "at first",
    "start out",
    "started out",
    "start with",
    "started with",
    "initially",
    "used to",
    "first written",
    "first used",
    "to begin with",
];

/// Something discussed but never decided: an assistant's suggestion no one agreed to.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Undecided {
    pub subject: String,
    pub predicate: String,
    pub suggested: String,
    pub source: Source,
}

/// What the slot channel found.
#[derive(Clone, Debug, Default)]
pub struct SlotAnswer {
    /// Beliefs answering the question, best first.
    pub beliefs: Vec<BeliefItem>,
    /// Beliefs on the path to the answer, for multi-hop questions.
    pub path: Vec<BeliefItem>,
    pub undecided: Vec<Undecided>,
    /// What the question asks about that Orbit holds nothing for.
    pub gaps: Vec<String>,
    /// Whether the question named something Orbit knows and asked for something it models.
    pub understood: bool,
}

/// The catalogue predicates a question points at, target first.
pub fn predicates_in(query: &str) -> Vec<&'static str> {
    let q = format!(" {} ", query.to_lowercase());
    let mut found: Vec<(usize, &'static str)> = catalog::PREDICATES
        .iter()
        .filter_map(|p| {
            p.cues
                .iter()
                .filter_map(|cue| q.find(&format!(" {cue}")).or_else(|| q.find(cue)))
                .min()
                .map(|at| (at, p.name))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

/// Which version the question asks for.
pub fn when_in(query: &str, as_of: Option<DateTime<Utc>>) -> When {
    if let Some(t) = as_of {
        return When::AsOf(t);
    }
    let q = query.to_lowercase();
    if FIRST_CUES.iter().any(|c| q.contains(c)) {
        When::First
    } else {
        When::Now
    }
}

pub async fn answer(memory: &Memory, query: &str, as_of: Option<DateTime<Utc>>) -> Result<SlotAnswer, MemoryError> {
    let mentions = memory.mentioned(query).await?;
    let predicates = predicates_in(query);
    // The target is the first predicate said about a kind of thing the question names; for a
    // chained question nothing named fits, and the first predicate is the target.
    let fits = |name: &&&str| {
        catalog::get(name).is_some_and(|p| mentions.iter().any(|m| p.subject_types.contains(&m.kind.as_str())))
    };
    // A question about a decision's reason or rejected options targets those, whatever else it names.
    let direct = predicates
        .iter()
        .find(|p| RATIONALE.contains(*p))
        .or_else(|| predicates.iter().find(fits));
    let Some(target) = direct.or(predicates.first()).map(|p| p.to_string()) else {
        let mut out = SlotAnswer::default();
        if let Some(m) = mentions.first() {
            out.gaps.push(format!(
                "Orbit holds no structured memory for what this asks about {}",
                m.name
            ));
        }
        return Ok(out);
    };
    if mentions.is_empty() {
        return Ok(SlotAnswer {
            gaps: vec!["the question names nothing Orbit knows".into()],
            ..Default::default()
        });
    }
    let when = when_in(query, as_of);
    let named: Vec<Uuid> = mentions.iter().map(|m| m.entity_id).collect();

    // Hops only for a chained question: when the target is said about something the question
    // names, the answer is about that thing or there is none. Following links from it would
    // reach unrelated things through shared neighbours (two projects on the same database).
    let max_hops = if direct.is_some() { 0 } else { MAX_HOPS };
    let mut frontier = named.clone();
    let mut visited = named.clone();
    let mut beliefs = Vec::new();
    for hop in 0..=max_hops {
        beliefs = memory.beliefs(&frontier, std::slice::from_ref(&target), when).await?;
        if !beliefs.is_empty() || hop == max_hops {
            break;
        }
        let next: Vec<Uuid> = memory
            .neighbours(&frontier)
            .await?
            .into_iter()
            .filter(|id| !visited.contains(id))
            .collect();
        if next.is_empty() {
            break;
        }
        visited.extend(&next);
        frontier = next;
    }
    let path = if beliefs.is_empty() || frontier == named {
        Vec::new()
    } else {
        let path_predicates: Vec<String> = predicates
            .iter()
            .filter(|p| **p != target)
            .map(|p| p.to_string())
            .collect();
        let mut path = memory.beliefs(&visited, &path_predicates, When::Now).await?;
        path.retain(|b| b.predicate != target);
        path
    };
    let beliefs = if RATIONALE.contains(&target.as_str()) {
        about_decision(memory, beliefs, &predicates, &mentions).await?
    } else {
        beliefs
    };
    let beliefs = best_scope(beliefs, query);

    let mut out = SlotAnswer {
        beliefs,
        path,
        understood: true,
        ..Default::default()
    };
    if out.beliefs.is_empty() {
        out.undecided = memory
            .undecided(&named, std::slice::from_ref(&target))
            .await?
            .into_iter()
            .map(|(subject, predicate, suggested, source)| Undecided {
                subject,
                predicate,
                suggested,
                source,
            })
            .collect();
        let names: Vec<&str> = mentions.iter().map(|m| m.name.as_str()).collect();
        out.gaps.push(if out.undecided.is_empty() {
            format!("no {} is recorded for {}", target.replace('_', " "), names.join(", "))
        } else {
            format!(
                "a {} was suggested for {} but never decided",
                target.replace('_', " "),
                names.join(", ")
            )
        });
    }
    Ok(out)
}

/// Predicates about a decision rather than about a thing.
const RATIONALE: &[&str] = &["chose_because", "rejected_option"];

/// Keeps the reasons or rejected options of the decision the question is about: the one another
/// predicate in it names ("why that *database*"), or the one whose value it names ("why
/// *PostgreSQL 18*"). With no such pointer, all are kept.
async fn about_decision(
    memory: &Memory,
    beliefs: Vec<BeliefItem>,
    predicates: &[&str],
    mentions: &[orbit_memory::entity::Mention],
) -> Result<Vec<BeliefItem>, MemoryError> {
    let mut decision = predicates
        .iter()
        .find(|p| !RATIONALE.contains(*p))
        .map(|p| p.to_string());
    if decision.is_none() {
        let subjects: Vec<Uuid> = beliefs.iter().map(|b| b.subject_id).collect();
        let current = memory.beliefs(&subjects, &[], When::Now).await?;
        decision = current
            .iter()
            .find(|b| !RATIONALE.contains(&b.predicate.as_str()) && mentions.iter().any(|m| m.name == b.value))
            .map(|b| b.predicate.clone());
    }
    let Some(decision) = decision else { return Ok(beliefs) };
    let matching: Vec<BeliefItem> = beliefs
        .iter()
        .filter(|b| b.scope.get("about") == Some(&decision))
        .cloned()
        .collect();
    Ok(if matching.is_empty() { beliefs } else { matching })
}

/// Versions scoped to what the question names first, then general ones; versions scoped to
/// something the question does not name are dropped when a better fit exists.
fn best_scope(mut items: Vec<BeliefItem>, query: &str) -> Vec<BeliefItem> {
    let q = query.to_lowercase();
    let fit = |b: &BeliefItem| -> u8 {
        if b.scope.is_empty() {
            1
        } else if b.scope.values().all(|v| q.contains(&v.to_lowercase())) {
            2
        } else {
            0
        }
    };
    let best = items.iter().map(fit).max().unwrap_or(0);
    if best > 0 {
        items.retain(|b| fit(b) > 0);
    }
    items.sort_by_key(|b| std::cmp::Reverse(fit(b)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_predicate_named_first_is_the_target() {
        assert_eq!(predicates_in("Which database does Heron use now?"), ["database"]);
        assert_eq!(
            predicates_in("What traffic cap applies to the service that the project Asha leads depends on?"),
            ["request_cap", "depends_on", "lead"]
        );
        assert!(predicates_in("Which message queue does Heron use?").is_empty());
    }

    #[test]
    fn project_questions_accept_common_paraphrases() {
        assert!(predicates_in("Who maintains Quill?").contains(&"lead"));
        assert!(predicates_in("What are my pending tasks for Quill?").contains(&"intends"));
        assert!(predicates_in("What is Heron implemented in?").contains(&"language"));
        assert!(predicates_in("What does Asha use for its persistence layer?").contains(&"database"));
    }

    #[test]
    fn first_values_are_asked_for_in_words() {
        assert_eq!(when_in("Which database did Quill start out on?", None), When::First);
        assert_eq!(when_in("What language was Ember first written in?", None), When::First);
        assert_eq!(when_in("Which database does Quill use now?", None), When::Now);
    }
}
