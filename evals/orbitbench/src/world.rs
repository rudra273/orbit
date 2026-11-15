//! The world: a person's projects, people and services, as typed facts on a timeline.
//!
//! Every fact has a day it became true and, if it changed, the fact that replaced it. Questions
//! are answered from this structure, never from the rendered text, so their answers are exact
//! ([15 §6.1](../../../docs/validation/15-evaluation.md)).

use evalkit::Rng;
use serde::{Deserialize, Serialize};

pub const DAYS: u32 = 365;

const PROJECTS: &[&str] = &[
    "Heron", "Quill", "Lattice", "Ember", "Juniper", "Corvid", "Tundra", "Basalt", "Marlin", "Saffron", "Kestrel",
    "Obsidian", "Willow", "Cobalt", "Fennel", "Granite", "Halcyon", "Indigo", "Jasper", "Kelp", "Larkspur", "Mistral",
    "Nimbus", "Onyx", "Pumice", "Quartz", "Rook", "Sable", "Thistle", "Umber", "Vireo", "Wren", "Yarrow", "Zephyr",
    "Alder", "Bramble", "Cinder", "Dune", "Egret", "Flint", "Gannet", "Hazel", "Ibis", "Jackdaw", "Kiln", "Lichen",
    "Moraine", "Nettle", "Osprey", "Petrel", "Quokka", "Rowan", "Sorrel", "Tern", "Upland", "Vetch", "Warbler",
    "Xenon", "Yew", "Zinnia",
];
const PEOPLE: &[&str] = &[
    "Asha", "Bruno", "Chen", "Dara", "Elif", "Farid", "Greta", "Hiro", "Ines", "Jonas", "Kavya", "Luca", "Mei",
    "Nadia", "Omar", "Priya", "Quentin", "Rosa", "Sven", "Tara",
];
const SERVICES: &[&str] = &[
    "authgate",
    "ledgerd",
    "mailroom",
    "searchlight",
    "billingd",
    "geofence",
    "notifier",
    "imagepipe",
    "ratewall",
    "tokenvault",
    "eventbus",
    "pricing-api",
];
pub const DATABASES: &[&str] = &[
    "PostgreSQL 18",
    "SQLite",
    "MySQL 8.4",
    "MongoDB",
    "DynamoDB",
    "CockroachDB",
    "ClickHouse",
    "Redis",
];
pub const LANGUAGES: &[&str] = &["Rust", "Go", "Python", "TypeScript", "Kotlin", "Elixir"];
const REASONS: &[&str] = &[
    "it handles our write load without tuning",
    "the team already knows it well",
    "it keeps operations simple",
    "its migration tooling is the best we tried",
    "it is cheap to run at our size",
    "it has the strongest consistency guarantees",
];
pub const HOSTING: &[&str] = &["Fly.io", "AWS ECS", "Hetzner", "Google Cloud Run", "Render", "Railway"];
const LIBRARIES: &[(&str, u32)] = &[
    ("tokio", 1),
    ("axum", 0),
    ("serde", 1),
    ("sqlx", 0),
    ("reqwest", 0),
    ("clap", 4),
];
const STRATEGIES: &[&str] = &["bluegreen", "rolling", "canary", "immediate"];

/// What a fact is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    Database,
    Language,
    Hosting,
    RateLimit,
    /// The production deploy command, typed by the user.
    DeployProd,
    /// A near-identical staging command, suggested by the assistant: the confusable for `DeployProd`.
    DeployStaging,
    /// A pinned library version, written as a Cargo line.
    Pin,
    Lead,
    DependsOn,
    /// A service's request cap (the subject is a service).
    ServiceLimit,
    /// The owner's preferred language within a scope (the subject is the owner).
    PreferredLanguage,
    /// Why the project's first database was chosen (scope: `database`).
    Reason,
    /// A database considered for the project and rejected (scope: `database`).
    Rejected,
}

/// Who put a fact into the world, and how firmly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The user said it.
    Stated,
    /// The user stated a value that a later fact corrects as wrong from the start.
    Mistaken,
    /// An explicit assistant report, not the owner's statement.
    Reported,
    /// A value whose association with the subject is only assumed.
    Assumed,
    /// The assistant proposed it and the user did not agree: not a decision.
    Proposed,
    /// Shown in a file from the user's own repository.
    Observed,
    /// Said by no one: Orbit should infer it from the user's repeated choices.
    Inferred,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fact {
    pub id: usize,
    pub subject: String,
    pub slot: Slot,
    pub value: String,
    /// Narrows where it applies, such as "systems programming"; empty for everywhere.
    pub scope: String,
    pub origin: Origin,
    pub day: u32,
    /// The fact that replaced this one (a change, or a correction of a mistake).
    pub replaced_by: Option<usize>,
    /// Whether the replacement says the old value was wrong (correction) or that things changed.
    pub corrected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct World {
    pub seed: u64,
    pub projects: Vec<String>,
    pub facts: Vec<Fact>,
}

impl World {
    /// A world with `projects` projects (at most the size of the name pool).
    pub fn generate(seed: u64, projects: usize) -> Self {
        let mut rng = Rng::new(seed).fork("world");
        let mut names: Vec<&str> = PROJECTS.to_vec();
        rng.shuffle(&mut names);
        let names: Vec<String> = names
            .into_iter()
            .take(projects.min(PROJECTS.len()))
            .map(String::from)
            .collect();
        let mut w = World {
            seed,
            projects: names.clone(),
            facts: Vec::new(),
        };

        let mut services: Vec<&str> = SERVICES.to_vec();
        rng.shuffle(&mut services);
        for (i, project) in names.iter().enumerate() {
            let p = project.as_str();
            w.with_history(&mut rng, p, Slot::Database, DATABASES, 0.4);
            w.rationale(&mut rng, p);
            w.with_history(&mut rng, p, Slot::Language, LANGUAGES, 0.3);
            if rng.chance(0.6) {
                w.add(
                    p,
                    Slot::Hosting,
                    rng.pick(HOSTING),
                    "",
                    Origin::Stated,
                    rng.range(1, DAYS),
                );
            } else {
                // Proposed by the assistant and never agreed: "which hosting did I decide on?" has no answer.
                w.add(
                    p,
                    Slot::Hosting,
                    rng.pick(HOSTING),
                    "",
                    Origin::Proposed,
                    rng.range(1, DAYS),
                );
            }
            w.rate_limit(&mut rng, p);
            w.deploy(&mut rng, p);
            w.pin(&mut rng, p);
            let lead = PEOPLE[i % PEOPLE.len()];
            w.add(p, Slot::Lead, lead, "", Origin::Stated, rng.range(1, DAYS));
            if i < services.len() {
                let service = services[i];
                w.add(p, Slot::DependsOn, service, "", Origin::Stated, rng.range(1, DAYS));
                let cap = format!("{} requests per second", rng.range(2, 60) * 25);
                w.add(
                    service,
                    Slot::ServiceLimit,
                    &cap,
                    "",
                    Origin::Stated,
                    rng.range(1, DAYS),
                );
            }
        }
        // Scoped preferences: an early general one and a later, narrower one.
        w.add(
            "owner",
            Slot::PreferredLanguage,
            "Python",
            "data scripts",
            Origin::Stated,
            rng.range(1, 60),
        );
        w.add(
            "owner",
            Slot::PreferredLanguage,
            "Rust",
            "systems programming",
            Origin::Stated,
            rng.range(120, 300),
        );
        w
    }

    fn add(&mut self, subject: &str, slot: Slot, value: &str, scope: &str, origin: Origin, day: u32) -> usize {
        let id = self.facts.len();
        self.facts.push(Fact {
            id,
            subject: subject.to_string(),
            slot,
            value: value.to_string(),
            scope: scope.to_string(),
            origin,
            day,
            replaced_by: None,
            corrected: false,
        });
        id
    }

    fn replace(&mut self, old: usize, new: usize, corrected: bool) {
        self.facts[old].replaced_by = Some(new);
        self.facts[old].corrected = corrected;
    }

    /// A stated value that, with probability `p_change`, later changes to a different one.
    fn with_history(&mut self, rng: &mut Rng, project: &str, slot: Slot, pool: &[&str], p_change: f64) {
        let first = rng.pick(pool).to_string();
        let day = rng.range(1, DAYS / 2);
        let a = self.add(project, slot, &first, "", Origin::Stated, day);
        if rng.chance(p_change) {
            let mut next = rng.pick(pool).to_string();
            while next == first {
                next = rng.pick(pool).to_string();
            }
            let b = self.add(project, slot, &next, "", Origin::Stated, rng.range(day + 10, DAYS));
            self.replace(a, b, false);
        }
    }

    /// The reason for the first database, and an option rejected for it, said the same day.
    fn rationale(&mut self, rng: &mut Rng, project: &str) {
        let Some(first) = self.find(project, Slot::Database).next().cloned() else {
            return;
        };
        self.add(
            project,
            Slot::Reason,
            rng.pick(REASONS),
            "database",
            Origin::Stated,
            first.day,
        );
        let mut rejected = rng.pick(DATABASES).to_string();
        while self.find(project, Slot::Database).any(|f| f.value == rejected) {
            rejected = rng.pick(DATABASES).to_string();
        }
        self.add(
            project,
            Slot::Rejected,
            &rejected,
            "database",
            Origin::Stated,
            first.day,
        );
    }

    /// Half the rate limits are first stated wrongly and corrected a few days later.
    fn rate_limit(&mut self, rng: &mut Rng, project: &str) {
        let right = rng.range(2, 40) * 50;
        let day = rng.range(1, DAYS - 20);
        if rng.chance(0.5) {
            let wrong = right / 2;
            let a = self.add(project, Slot::RateLimit, &wrong.to_string(), "", Origin::Mistaken, day);
            let b = self.add(
                project,
                Slot::RateLimit,
                &right.to_string(),
                "",
                Origin::Stated,
                day + rng.range(1, 14),
            );
            self.replace(a, b, true);
        } else {
            self.add(project, Slot::RateLimit, &right.to_string(), "", Origin::Stated, day);
        }
    }

    /// The production command and its staging look-alike.
    fn deploy(&mut self, rng: &mut Rng, project: &str) {
        let slug = project.to_lowercase();
        let strategy = rng.pick(STRATEGIES);
        let prod = format!("flyctl deploy --app {slug}-prod --config fly.prod.toml --strategy {strategy}");
        let staging = format!("flyctl deploy --app {slug}-staging --config fly.staging.toml --strategy {strategy}");
        let day = rng.range(1, DAYS - 5);
        self.add(project, Slot::DeployStaging, &staging, "", Origin::Proposed, day);
        self.add(
            project,
            Slot::DeployProd,
            &prod,
            "",
            Origin::Stated,
            day + rng.range(0, 5),
        );
    }

    /// A pinned version that sometimes moves by one patch release: near-identical exact strings.
    fn pin(&mut self, rng: &mut Rng, project: &str) {
        let (lib, major) = *rng.pick(LIBRARIES);
        let (minor, patch) = (rng.range(1, 48), rng.range(0, 9));
        let first = format!("{lib} = \"{major}.{minor}.{patch}\"");
        let day = rng.range(1, DAYS / 2);
        let a = self.add(project, Slot::Pin, &first, lib, Origin::Stated, day);
        if rng.chance(0.3) {
            let next = format!("{lib} = \"{major}.{minor}.{}\"", patch + 1);
            let b = self.add(project, Slot::Pin, &next, lib, Origin::Stated, rng.range(day + 5, DAYS));
            self.replace(a, b, false);
        }
    }

    /// The fact of `slot` for `subject` that holds at the end of the timeline, if the user ever stated one.
    pub fn current(&self, subject: &str, slot: Slot) -> Option<&Fact> {
        self.facts
            .iter()
            .find(|f| f.subject == subject && f.slot == slot && f.replaced_by.is_none() && f.origin == Origin::Stated)
    }

    pub fn find(&self, subject: &str, slot: Slot) -> impl Iterator<Item = &Fact> {
        self.facts
            .iter()
            .filter(move |f| f.subject == subject && f.slot == slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_world() {
        let a = serde_json::to_string(&World::generate(3, 8)).unwrap();
        let b = serde_json::to_string(&World::generate(3, 8)).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn every_replacement_is_later_and_corrections_replace_mistakes() {
        let w = World::generate(11, 30);
        for f in &w.facts {
            if let Some(next) = f.replaced_by {
                assert!(w.facts[next].day > f.day || f.corrected);
                assert_eq!(f.corrected, f.origin == Origin::Mistaken);
            }
        }
        assert!(w.facts.iter().any(|f| f.corrected), "some corrections");
        assert!(
            w.facts.iter().any(|f| f.replaced_by.is_some() && !f.corrected),
            "some changes"
        );
    }
}
