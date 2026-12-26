//! The predicate registry ([05 §8](../../../docs/architecture/05-memory-model.md)): what each
//! predicate means, how it behaves in revision, how a belief about it is phrased, and the words
//! that point at it in a question.
//!
//! It starts small and curated. A client may propose a predicate that is not listed; it is
//! accepted as functional and fluent, and phrased generically, until it is curated.

use orbit_core::Integrity;
use orbit_revision::{Cardinality, PredicateInfo, Temporality};
use serde::Serialize;

/// What the object of a predicate is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    /// A named thing: a technology, person, service or project.
    Entity,
    /// A value copied byte for byte from the evidence: a number, a command, a version line.
    Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct Predicate {
    pub name: &'static str,
    pub description: &'static str,
    /// How a belief reads; `{s}` is the subject, `{o}` the object.
    pub phrase: &'static str,
    pub object: ObjectKind,
    /// The entity type of an entity object, such as `technology`.
    pub object_type: Option<&'static str>,
    /// The entity types this predicate is said about.
    pub subject_types: &'static [&'static str],
    #[serde(skip)]
    pub info: PredicateInfo,
    /// The kind a belief about it has: `project.stack`, `preference`…
    pub kind: &'static str,
    /// The lowest channel a belief may rest on (INV-6 floors).
    #[serde(skip)]
    pub min_integrity: Integrity,
    /// Words in a question that point at this predicate.
    #[serde(skip)]
    pub cues: &'static [&'static str],
}

const FLUENT_ONE: PredicateInfo = PredicateInfo {
    cardinality: Cardinality::Functional,
    temporality: Temporality::Fluent,
};
const FLUENT_MANY: PredicateInfo = PredicateInfo {
    cardinality: Cardinality::Multi,
    temporality: Temporality::Fluent,
};

pub const PREDICATES: &[Predicate] = &[
    Predicate {
        name: "database",
        description: "The database or datastore a project keeps its data in.",
        phrase: "{s} uses {o} as its database",
        object: ObjectKind::Entity,
        object_type: Some("technology"),
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.stack",
        min_integrity: Integrity::Agent,
        cues: &[
            "database",
            "datastore",
            "persistence layer",
            "persist data",
            "data store",
            "stored",
            "store its data",
            "keep its data",
            "db",
        ],
    },
    Predicate {
        name: "language",
        description: "The programming language a project is written in.",
        phrase: "{s} is written in {o}",
        object: ObjectKind::Entity,
        object_type: Some("technology"),
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.stack",
        min_integrity: Integrity::Agent,
        cues: &[
            "language",
            "coded in",
            "implemented in",
            "written in",
            "built with",
            "codebase",
            "programming",
        ],
    },
    Predicate {
        name: "hosting",
        description: "Where a project is deployed and runs.",
        phrase: "{s} is hosted on {o}",
        object: ObjectKind::Entity,
        object_type: Some("technology"),
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.stack",
        min_integrity: Integrity::Agent,
        cues: &["hosted", "hosting", "host", "deployed to", "deployed on", "runs on"],
    },
    Predicate {
        name: "rate_limit",
        description: "A project's API rate limit in requests per minute: the number only, such as 750, without its unit.",
        phrase: "{s}'s API rate limit is {o} requests per minute",
        object: ObjectKind::Value,
        object_type: None,
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.config",
        min_integrity: Integrity::Agent,
        cues: &["rate limit", "requests per minute", "limit"],
    },
    Predicate {
        name: "deploy_command",
        description: "The command used to deploy a project to an environment; scope it with `environment`.",
        phrase: "{s} is deployed with {o}",
        object: ObjectKind::Value,
        object_type: None,
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.procedure",
        min_integrity: Integrity::UserRelayed,
        cues: &["deploy", "command", "release"],
    },
    Predicate {
        name: "pinned_version",
        description: "A dependency version a project pins, as the exact line; scope it with `library`.",
        phrase: "{s} pins {o}",
        object: ObjectKind::Value,
        object_type: None,
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.config",
        min_integrity: Integrity::Agent,
        cues: &["version", "pinned", "pin", "cargo.toml"],
    },
    Predicate {
        name: "lead",
        description: "The person who leads a project.",
        phrase: "{o} leads {s}",
        object: ObjectKind::Entity,
        object_type: Some("person"),
        subject_types: &["project"],
        info: FLUENT_ONE,
        kind: "project.people",
        min_integrity: Integrity::Agent,
        cues: &["lead", "leads", "in charge", "owner of", "responsible for", "maintains"],
    },
    Predicate {
        name: "depends_on",
        description: "A service a project calls or relies on.",
        phrase: "{s} depends on {o}",
        object: ObjectKind::Entity,
        object_type: Some("service"),
        subject_types: &["project"],
        info: FLUENT_MANY,
        kind: "project.architecture",
        min_integrity: Integrity::Agent,
        cues: &["depends on", "calls", "relies on", "dependency", "service"],
    },
    Predicate {
        name: "request_cap",
        description: "The traffic cap a service enforces, as stated.",
        phrase: "{s} caps traffic at {o}",
        object: ObjectKind::Value,
        object_type: None,
        subject_types: &["service"],
        info: FLUENT_ONE,
        kind: "service.config",
        min_integrity: Integrity::Agent,
        cues: &["cap", "caps", "traffic", "throttle", "requests per second"],
    },
    Predicate {
        name: "preferred_language",
        description: "A programming language the owner prefers; scope it with `area`, such as systems programming.",
        phrase: "{s} prefers {o}",
        object: ObjectKind::Entity,
        object_type: Some("technology"),
        subject_types: &["self"],
        info: FLUENT_ONE,
        kind: "preference",
        min_integrity: Integrity::UserRelayed,
        cues: &["prefer", "like", "favourite", "favorite"],
    },
    Predicate {
        name: "chose_because",
        description: "Why a decision about a project was made, as the reason stated; scope it with `about` = the \
                      decision's predicate, such as database.",
        phrase: "{s} chose it because {o}",
        object: ObjectKind::Value,
        object_type: None,
        subject_types: &["project"],
        info: FLUENT_MANY,
        kind: "project.rationale",
        min_integrity: Integrity::UserRelayed,
        cues: &["why", "reason", "because"],
    },
    Predicate {
        name: "rejected_option",
        description: "An option considered for a project and rejected; scope it with `about` = the decision's \
                      predicate, such as database.",
        phrase: "{s} rejected {o}",
        object: ObjectKind::Entity,
        object_type: Some("technology"),
        subject_types: &["project"],
        info: FLUENT_MANY,
        kind: "project.decision",
        min_integrity: Integrity::UserRelayed,
        cues: &["rejected", "reject", "ruled out", "decided against", "instead of"],
    },
    Predicate {
        name: "tends_to_choose",
        description: "A choice the owner makes again and again, such as the database they usually pick; scope it with \
                      `about` = the choice's predicate, such as database. Orbit also infers these from repeated choices.",
        phrase: "{s} tends to choose {o}",
        object: ObjectKind::Entity,
        object_type: Some("technology"),
        subject_types: &["self"],
        info: FLUENT_MANY,
        kind: "identity.tendency",
        min_integrity: Integrity::UserRelayed,
        cues: &[
            "tend to choose",
            "tends to choose",
            "tend to pick",
            "usually choose",
            "usually pick",
            "go-to",
        ],
    },
    Predicate {
        name: "intends",
        description: "Something the user said they will do, in their words; scope it with `project` when it is about one.",
        phrase: "{s} intends to {o}",
        object: ObjectKind::Value,
        object_type: None,
        subject_types: &["self"],
        info: FLUENT_MANY,
        kind: "prospective.intention",
        min_integrity: Integrity::UserRelayed,
        cues: &[
            "said i'd",
            "i'd do",
            "intend",
            "plan to",
            "planned to",
            "going to",
            "remind",
            "to do",
            "todo",
            "next steps",
            "pending tasks",
            "left to do",
        ],
    },
];

/// The catalogue predicates whose cue words appear in `text` as whole words.
pub fn cued(text: &str) -> Vec<&'static str> {
    let lower = text.to_lowercase();
    let whole = |cue: &str| {
        lower.match_indices(cue).any(|(at, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            edge(lower[..at].chars().next_back()) && edge(lower[at + cue.len()..].chars().next())
        })
    };
    PREDICATES
        .iter()
        .filter(|p| p.cues.iter().any(|cue| whole(cue)))
        .map(|p| p.name)
        .collect()
}

pub fn get(name: &str) -> Option<&'static Predicate> {
    PREDICATES.iter().find(|p| p.name == name)
}

/// Behaviour of a predicate that is not listed: one value at a time, which may change.
pub const UNLISTED: PredicateInfo = FLUENT_ONE;

/// A predicate name a client may use: lower snake case, 2 to 48 characters.
pub fn valid_name(name: &str) -> bool {
    (2..=48).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phrase_names_both_ends_and_has_no_digits() {
        for p in PREDICATES {
            assert!(p.phrase.contains("{s}") && p.phrase.contains("{o}"), "{}", p.name);
            assert!(
                !p.phrase.chars().any(|c| c.is_ascii_digit()),
                "digits belong in handles: {}",
                p.name
            );
            assert!(valid_name(p.name));
            assert_eq!(p.object == ObjectKind::Entity, p.object_type.is_some(), "{}", p.name);
        }
        assert!(!valid_name("Rate Limit") && !valid_name("x"));
    }
}
