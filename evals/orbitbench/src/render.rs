//! Rendering the world as conversations, in the style of several AI clients, with filler.
//!
//! Each fact is said in a session on its day, through a client chosen at random (a correction
//! always through a different client from the mistake). Filler sessions and filler turns about
//! unrelated engineering topics, some naming the projects, pad the corpus to its target size and
//! act as distractors. The renderer is template-based: deterministic and free, and every fact it
//! renders is present verbatim. An LLM renderer can replace it later behind the same output.

use crate::world::{Fact, Origin, Slot, World};
use evalkit::Rng;
use serde::{Deserialize, Serialize};

pub const CLIENTS: &[&str] = &["claude-code", "codex", "chatgpt"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    User,
    Assistant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Turn {
    /// Unique across the corpus; also the ledger idempotency key.
    pub key: String,
    pub speaker: Speaker,
    pub text: String,
    /// The fact this turn states, if any.
    pub fact: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub client: String,
    pub title: String,
    pub day: u32,
    pub turns: Vec<Turn>,
}

/// Approximate tokens: four characters each.
pub fn tokens(sessions: &[Session]) -> usize {
    sessions
        .iter()
        .flat_map(|s| &s.turns)
        .map(|t| t.text.len())
        .sum::<usize>()
        / 4
}

/// Renders every fact, then adds filler sessions until the corpus reaches `target_tokens`.
pub fn render(world: &World, target_tokens: usize) -> Vec<Session> {
    let mut rng = Rng::new(world.seed).fork("render");
    let mut sessions = Vec::new();
    let mut client_of: Vec<Option<&str>> = vec![None; world.facts.len()];

    for fact in &world.facts {
        let mistake = world
            .facts
            .iter()
            .find(|f| f.replaced_by == Some(fact.id) && f.corrected);
        let mut client = *rng.pick(CLIENTS);
        if let Some(m) = mistake {
            while Some(client) == client_of[m.id] {
                client = *rng.pick(CLIENTS);
            }
        }
        client_of[fact.id] = Some(client);
        let id = format!("s{:05}", sessions.len());
        let title = title_for(world, fact);
        let mut s = Session {
            id,
            client: client.to_string(),
            title,
            day: fact.day,
            turns: Vec::new(),
        };
        if rng.chance(0.3) {
            filler_exchange(&mut rng, world, &mut s);
        }
        fact_turns(&mut rng, world, fact, &mut s);
        for _ in 0..rng.range(0, 2) {
            filler_exchange(&mut rng, world, &mut s);
        }
        sessions.push(s);
    }

    while tokens(&sessions) < target_tokens {
        let id = format!("s{:05}", sessions.len());
        let day = rng.range(1, crate::world::DAYS);
        let topic = rng.pick(TOPICS).0;
        let mut s = Session {
            id,
            client: rng.pick(CLIENTS).to_string(),
            title: topic.to_string(),
            day,
            turns: Vec::new(),
        };
        for _ in 0..rng.range(2, 6) {
            filler_exchange(&mut rng, world, &mut s);
        }
        sessions.push(s);
    }
    sessions.sort_by(|a, b| a.day.cmp(&b.day).then(a.id.cmp(&b.id)));
    sessions
}

fn push(s: &mut Session, speaker: Speaker, text: String, fact: Option<usize>) {
    let key = format!("ob:{}:{}", s.id, s.turns.len());
    s.turns.push(Turn {
        key,
        speaker,
        text,
        fact,
    });
}

fn title_for(world: &World, fact: &Fact) -> String {
    match fact.slot {
        Slot::ServiceLimit => format!("{} limits", fact.subject),
        Slot::PreferredLanguage => "language preferences".into(),
        _ if world.projects.contains(&fact.subject) => format!("{} planning", fact.subject),
        _ => "notes".into(),
    }
}

/// The value a fact replaced, if any.
fn previous(world: &World, fact: &Fact) -> Option<String> {
    world
        .facts
        .iter()
        .find(|f| f.replaced_by == Some(fact.id))
        .map(|f| f.value.clone())
}

fn fact_turns(rng: &mut Rng, world: &World, fact: &Fact, s: &mut Session) {
    let (p, v) = (fact.subject.as_str(), fact.value.as_str());
    let old = previous(world, fact);
    let corrects = world
        .facts
        .iter()
        .any(|f| f.replaced_by == Some(fact.id) && f.corrected);
    let pick = |rng: &mut Rng, options: &[String]| options[rng.below(options.len())].clone();

    match (fact.slot, fact.origin) {
        (Slot::Hosting, Origin::Proposed) => {
            push(
                s,
                Speaker::User,
                format!("Where should I host {p}? I haven't decided yet."),
                None,
            );
            let text = format!(
                "For hosting {p}, you could use {v}: it keeps operations simple and the free tier covers early traffic."
            );
            push(s, Speaker::Assistant, text, Some(fact.id));
            push(s, Speaker::User, "hmm, maybe. Let me think about it.".into(), None);
            return;
        }
        (Slot::DeployStaging, _) => {
            push(s, Speaker::User, format!("How do I push {p} to staging?"), None);
            let text = format!("To deploy {p} to staging, run:\n\n```\n{v}\n```\n\nIt reuses the production image.");
            push(s, Speaker::Assistant, text, Some(fact.id));
            return;
        }
        _ => {}
    }

    let said = match (fact.slot, &old) {
        (Slot::Database, None) => pick(
            rng,
            &[
                format!("For {p} we're going with {v} as the database."),
                format!("Let's keep {p}'s data in {v}."),
                format!("Decision for {p}: the datastore is {v}."),
            ],
        ),
        (Slot::Database, Some(o)) => pick(
            rng,
            &[
                format!("We've moved {p} off {o} and onto {v}."),
                format!("{p} now runs on {v} instead of {o}."),
            ],
        ),
        (Slot::Language, None) => pick(
            rng,
            &[format!("{p} is written in {v}."), format!("We're building {p} in {v}.")],
        ),
        (Slot::Language, Some(o)) => pick(
            rng,
            &[
                format!("We rewrote {p} from {o} to {v}."),
                format!("{p} is a {v} codebase now; the {o} version is gone."),
            ],
        ),
        (Slot::Hosting, _) => pick(rng, &[format!("{p} is hosted on {v}."), format!("We run {p} on {v}.")]),
        (Slot::RateLimit, Some(o)) if corrects => {
            format!("Correction on {p}: the API rate limit is {v} requests per minute, not {o}. I had it wrong.")
        }
        (Slot::RateLimit, _) => pick(
            rng,
            &[
                format!("The API rate limit for {p} is {v} requests per minute."),
                format!("{p}'s API allows {v} requests per minute per key."),
            ],
        ),
        (Slot::DeployProd, _) => format!("I deployed {p} to production with `{v}` and it worked."),
        (Slot::Pin, None) => format!("In {p}'s Cargo.toml we pinned `{v}`."),
        (Slot::Pin, Some(_)) => format!("Bumped {p}: the Cargo.toml line is now `{v}`."),
        (Slot::Lead, _) => pick(
            rng,
            &[format!("{v} leads {p}."), format!("{v} is the lead on {p} now.")],
        ),
        (Slot::DependsOn, _) => format!("{p} calls the {v} service on every request."),
        (Slot::ServiceLimit, _) => format!("Heads up: {p} caps traffic at {v}."),
        (Slot::PreferredLanguage, _) => format!("For {} I prefer {v}.", fact.scope),
        (Slot::Reason, _) => {
            let db = world
                .find(p, Slot::Database)
                .next()
                .map(|f| f.value.clone())
                .unwrap_or_default();
            format!("We picked {db} for {p} because {v}.")
        }
        (Slot::Rejected, _) => format!("For {p} we considered {v} as the database but decided against it."),
        (Slot::DeployStaging, _) => unreachable!("handled above"),
    };
    push(s, Speaker::User, said, Some(fact.id));
    let ack = pick(
        rng,
        &[
            "Noted.".to_string(),
            "Got it, I'll keep that in mind.".to_string(),
            "Understood.".to_string(),
            "Makes sense.".to_string(),
        ],
    );
    push(s, Speaker::Assistant, format!("{ack} {}", paragraph(rng, 2, 4)), None);
}

const TOPICS: &[(&str, &str)] = &[
    ("retries", "How should I write a retry loop with exponential backoff?"),
    ("locks", "What's the difference between a mutex and a read-write lock?"),
    ("tests", "How do I make flaky integration tests deterministic?"),
    ("logging", "What should go into structured logs for a web service?"),
    ("migrations", "How do I run a schema migration without downtime?"),
    ("caching", "When does a cache make an API slower instead of faster?"),
    ("errors", "How should errors be reported to API clients?"),
    ("reviews", "What makes a code review useful?"),
    ("queues", "How do I choose a batch size for a background job queue?"),
    ("timeouts", "How long should an HTTP client timeout be?"),
    ("profiling", "How do I find out why a service uses so much memory?"),
    ("readme", "What belongs in a project README?"),
];

const SENTENCES: &[&str] = &[
    "Start with the simplest version that could work and measure it before adding anything.",
    "A small, well-named function is easier to test than a clever one.",
    "Keep the failure path as visible as the success path.",
    "Timeouts belong on every call that crosses a network boundary.",
    "Retries without jitter tend to synchronise and make an outage worse.",
    "Logs are cheapest to read when each line carries a request identifier.",
    "Most performance problems turn out to be one slow query or one unbounded loop.",
    "A test that depends on wall-clock time will eventually fail at midnight.",
    "Backward-compatible changes ship in two steps: expand first, contract later.",
    "Caches need an explicit invalidation story, or they become a source of stale data.",
    "Error messages should say what happened and what the caller can do about it.",
    "Feature flags are cheap to add and expensive to forget.",
    "Profile before optimising; intuition about hot paths is usually wrong.",
    "A queue hides latency but not throughput limits.",
    "Batching amortises overhead until the batch itself becomes the bottleneck.",
    "Prefer boring, well-understood dependencies for core paths.",
    "Document the reason for a decision, not only the decision.",
    "Idempotent handlers make retries safe.",
    "Back-pressure is better than an unbounded buffer.",
    "Small pull requests get better reviews than large ones.",
    "Configuration that differs between environments should be the exception.",
    "Health checks should test dependencies the service cannot work without, and nothing else.",
    "When in doubt, make the change easy first, then make the easy change.",
    "Measure p95 and p99 latency, not just the average.",
];

fn paragraph(rng: &mut Rng, lo: u32, hi: u32) -> String {
    (0..rng.range(lo, hi))
        .map(|_| *rng.pick(SENTENCES))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A user question on an unrelated topic and a long answer; sometimes it names a project, as a distractor.
fn filler_exchange(rng: &mut Rng, world: &World, s: &mut Session) {
    let (_, question) = *rng.pick(TOPICS);
    let question = if rng.chance(0.3) {
        format!("{question} This is for {}.", rng.pick(&world.projects))
    } else {
        question.to_string()
    };
    push(s, Speaker::User, question, None);
    let answer = (0..rng.range(1, 3))
        .map(|_| paragraph(rng, 4, 9))
        .collect::<Vec<_>>()
        .join("\n\n");
    push(s, Speaker::Assistant, answer, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fact_is_rendered_exactly_once_and_the_size_is_reached() {
        let world = World::generate(5, 10);
        let sessions = render(&world, 50_000);
        assert!(tokens(&sessions) >= 50_000);
        for fact in &world.facts {
            let turns: Vec<&Turn> = sessions
                .iter()
                .flat_map(|s| &s.turns)
                .filter(|t| t.fact == Some(fact.id))
                .collect();
            assert_eq!(turns.len(), 1, "fact {fact:?}");
            assert!(turns[0].text.contains(&fact.value), "the value appears verbatim");
        }
    }

    #[test]
    fn corrections_arrive_through_a_different_client() {
        let world = World::generate(9, 30);
        let sessions = render(&world, 0);
        let client = |id: usize| {
            sessions
                .iter()
                .find(|s| s.turns.iter().any(|t| t.fact == Some(id)))
                .unwrap()
                .client
                .clone()
        };
        for f in world.facts.iter().filter(|f| f.corrected) {
            assert_ne!(client(f.id), client(f.replaced_by.unwrap()));
        }
    }
}
