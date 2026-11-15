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
    /// A file from the user's own repository, read by a tool.
    Tool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Turn {
    /// Unique across the corpus; also the ledger idempotency key.
    pub key: String,
    pub speaker: Speaker,
    pub text: String,
    /// The fact this turn states, if any.
    pub fact: Option<usize>,
    /// What the exchange this turn belongs to is about. A new episode should start where it
    /// changes within a session (the gold boundaries for segmentation).
    #[serde(default)]
    pub topic: String,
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
        topic: String::new(),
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

/// Labels the turns added since `from` with their topic.
fn label(s: &mut Session, from: usize, topic: &str) {
    for turn in &mut s.turns[from..] {
        turn.topic = topic.to_string();
    }
}

fn fact_turns(rng: &mut Rng, world: &World, fact: &Fact, s: &mut Session) {
    let from = s.turns.len();
    state_fact(rng, world, fact, s);
    label(s, from, &format!("fact:{}", fact.id));
}

fn state_fact(rng: &mut Rng, world: &World, fact: &Fact, s: &mut Session) {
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

/// Filler topics: a user's question and sentences an answer to it would contain.
const TOPICS: &[(&str, &str, &[&str])] = &[
    (
        "retries",
        "How should I write a retry loop with exponential backoff?",
        &[
            "Double the backoff after each failed retry and cap it at a sensible maximum.",
            "Add random jitter to every backoff so retrying clients do not line up.",
            "Only retry errors that are transient; a retry of a validation error never succeeds.",
            "Give the retry loop a total budget, not just a maximum number of attempts.",
            "A retried request must be idempotent, or the retry loop will duplicate work.",
        ],
    ),
    (
        "locks",
        "What's the difference between a mutex and a read-write lock?",
        &[
            "A mutex lets one thread in at a time, whether it reads or writes.",
            "A read-write lock admits many readers together but only one writer.",
            "Under heavy writing a read-write lock is slower than a plain mutex.",
            "Hold a lock for as short a time as possible and never across a network call.",
            "Writers can starve behind a steady stream of readers unless the lock is fair.",
        ],
    ),
    (
        "tests",
        "How do I make flaky integration tests deterministic?",
        &[
            "Give each integration test its own database schema so tests cannot see each other.",
            "Inject the clock into the code under test instead of reading the system time.",
            "Seed every random generator in a test and print the seed when the test fails.",
            "Wait for a condition in a test, never for a fixed sleep.",
            "A flaky test that is retried until it passes hides a real race.",
        ],
    ),
    (
        "logging",
        "What should go into structured logs for a web service?",
        &[
            "Write each log line as one JSON object with a timestamp, a level and a message.",
            "Put the request identifier and the user identifier into every structured log line.",
            "Log the duration and the status of each request once, when it finishes.",
            "Keep secrets and personal data out of logs, even at debug level.",
            "Choose log field names once and use the same names in every service.",
        ],
    ),
    (
        "migrations",
        "How do I run a schema migration without downtime?",
        &[
            "Add the new column as nullable first, so the migration takes no long lock.",
            "Backfill the new column in small batches while the old code keeps running.",
            "Deploy code that writes both the old and the new schema before switching reads.",
            "Drop the old column only in a later migration, once nothing reads it.",
            "Create indexes concurrently during a migration, so writes are not blocked.",
        ],
    ),
    (
        "caching",
        "When does a cache make an API slower instead of faster?",
        &[
            "A cache with a low hit rate adds a lookup to every request and saves almost none.",
            "When cached entries expire together, the stampede that follows is slower than no cache.",
            "Serialising large values into a cache can cost more than recomputing them.",
            "A remote cache adds a network round trip that a fast query never needed.",
            "Measure the cache hit rate before trusting that the cache helps.",
        ],
    ),
    (
        "errors",
        "How should errors be reported to API clients?",
        &[
            "Return a stable machine-readable error code alongside the human-readable message.",
            "Use the HTTP status for the class of error and the body for the detail.",
            "Never put a stack trace or an internal identifier into an error response.",
            "Tell the API client whether repeating the request could succeed.",
            "Validation errors should name the field that was wrong and why.",
        ],
    ),
    (
        "reviews",
        "What makes a code review useful?",
        &[
            "A useful code review asks about the design first and the formatting last.",
            "Review comments should say why something matters, not only what to change.",
            "A reviewer who runs the change finds problems that reading alone misses.",
            "Agree in the review which comments block the merge and which are suggestions.",
            "Reviewing within a day keeps the author's context fresh.",
        ],
    ),
    (
        "queues",
        "How do I choose a batch size for a background job queue?",
        &[
            "Start with a batch size that finishes well inside the job's visibility timeout.",
            "Larger batches raise throughput until one failed job makes the whole batch repeat.",
            "Tune the batch size against the downstream system's write limits, not the queue's.",
            "Watch queue depth and job age; a growing backlog means the workers are too slow.",
            "Let a worker acknowledge each job in a batch separately when jobs can fail alone.",
        ],
    ),
    (
        "timeouts",
        "How long should an HTTP client timeout be?",
        &[
            "Set the HTTP client timeout a little above the slowest response you consider healthy.",
            "Use separate connect and read timeouts; connecting should fail much sooner.",
            "A timeout longer than the caller's own deadline only wastes the connection.",
            "Pass the remaining deadline downstream so every hop shares one timeout budget.",
            "Derive the timeout from measured p99 latency, then revisit it when latency changes.",
        ],
    ),
    (
        "profiling",
        "How do I find out why a service uses so much memory?",
        &[
            "Take a heap profile under real load before guessing where the memory went.",
            "Compare two heap snapshots taken minutes apart to see what keeps growing.",
            "Unbounded in-memory maps and caches are the usual cause of memory growth.",
            "Check whether the memory is live objects or fragmentation the allocator holds on to.",
            "Limit the service's memory in staging, so a leak shows up as a crash there first.",
        ],
    ),
    (
        "readme",
        "What belongs in a project README?",
        &[
            "A README should open with what the project does and who it is for.",
            "Show how to install and run the project in the first screen of the README.",
            "Include one complete example in the README that a newcomer can copy.",
            "Link from the README to deeper documentation instead of repeating it.",
            "State the project's status and how to report a problem.",
        ],
    ),
];

/// How many times a topic's own sentences are counted against the general ones when an answer is
/// drawn: most of an answer is about its question.
const ON_TOPIC: usize = 8;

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

/// A user question on an unrelated topic and a long answer, mostly about that question; sometimes
/// it names a project, as a distractor.
fn filler_exchange(rng: &mut Rng, world: &World, s: &mut Session) {
    let from = s.turns.len();
    let (topic, question, about) = *rng.pick(TOPICS);
    let question = if rng.chance(0.3) {
        format!("{question} This is for {}.", rng.pick(&world.projects))
    } else {
        question.to_string()
    };
    push(s, Speaker::User, question, None);
    let answer = (0..rng.range(1, 3))
        .map(|_| {
            (0..rng.range(4, 9))
                .map(|_| {
                    let i = rng.below(ON_TOPIC * about.len() + SENTENCES.len());
                    about
                        .get(i / ON_TOPIC)
                        .copied()
                        .unwrap_or_else(|| SENTENCES[i % SENTENCES.len()])
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    push(s, Speaker::Assistant, answer, None);
    label(s, from, topic);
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
