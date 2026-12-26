//! Claims and beliefs end to end: extraction tasks, verification, revision, lookup. Needs PostgreSQL.

use chrono::{DateTime, Duration, TimeZone, Utc};
use orbit_core::{AuthorRole, Integrity, Sensitivity};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use orbit_memory::{Act, ClaimProposal, EntityRef, Memory, Object, QuoteRef, Speaker, When};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

const TENANT: Uuid = Uuid::from_u128(0x3e3);

fn day(n: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 10, 0, 0).unwrap() + Duration::days(n)
}

/// Appends one conversation; returns the evidence ids of its turns as `ev_…`.
async fn say(
    pool: &PgPool,
    conversation: &str,
    client: &str,
    at: DateTime<Utc>,
    turns: &[(AuthorRole, &str)],
) -> Vec<String> {
    let ledger = Ledger::new(pool.clone(), TENANT);
    let source = ledger
        .upsert_source(&SourceSpec {
            kind: "conversation".into(),
            external_ref: conversation.into(),
            app: Some(client.into()),
            model: None,
            title: Some(conversation.into()),
            meta: Default::default(),
        })
        .await
        .unwrap();
    let events: Vec<_> = turns
        .iter()
        .enumerate()
        .map(|(i, (author, text))| {
            admit(IncomingEvent {
                seq: i as i32,
                author_role: *author,
                author_ref: None,
                occurred_at: at + Duration::minutes(i as i64),
                content: (*text).into(),
                idempotency_key: format!("{conversation}:{i}"),
                integrity: if *author == AuthorRole::User {
                    Integrity::UserDirect
                } else {
                    Integrity::Agent
                },
                sensitivity: Sensitivity::Work,
            })
            .unwrap()
        })
        .collect();
    ledger
        .append_batch(source, &events)
        .await
        .unwrap()
        .into_iter()
        .map(|a| format!("ev_{}", a.evidence_id.0.simple()))
        .collect()
}

fn project(name: &str) -> EntityRef {
    EntityRef {
        name: name.into(),
        kind: "project".into(),
    }
}

fn tech(name: &str) -> Object {
    Object::Entity(EntityRef {
        name: name.into(),
        kind: "technology".into(),
    })
}

fn claim(
    speaker: Speaker,
    act: Act,
    subject: EntityRef,
    predicate: &str,
    object: Object,
    quote: (&str, &str),
) -> ClaimProposal {
    ClaimProposal {
        speaker,
        act,
        subject,
        predicate: predicate.into(),
        object,
        negated: false,
        scope: BTreeMap::new(),
        quotes: vec![QuoteRef {
            evidence_id: quote.0.into(),
            text: quote.1.into(),
        }],
        referenced: vec![],
    }
}

/// Runs every pending task with proposals from `propose`, which sees each task.
async fn extract(
    memory: &Memory,
    mut propose: impl FnMut(&orbit_memory::ExtractionTask) -> Vec<ClaimProposal>,
) -> Vec<orbit_memory::ClaimOutcome> {
    let mut all = Vec::new();
    while let Some(task) = memory.next_task("test-client").await.unwrap() {
        let proposals = propose(&task);
        all.extend(
            memory
                .complete_task(&task.task_id, "test-client", &proposals, &[])
                .await
                .unwrap()
                .outcomes,
        );
    }
    all
}

async fn subject_id(memory: &Memory, name: &str) -> Uuid {
    memory
        .mentioned(name)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.name == name)
        .unwrap()
        .entity_id
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn proposals_are_verified_before_anything_is_stored(pool: PgPool) {
    let ev = say(
        &pool,
        "heron planning",
        "claude-code",
        day(0),
        &[
            (
                AuthorRole::User,
                "For Heron we're going with PostgreSQL 18 as the database.",
            ),
            (AuthorRole::Assistant, "Noted. You could also cache hot rows in Redis."),
            (
                AuthorRole::User,
                "The API rate limit for Heron is 400 requests per minute.",
            ),
        ],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    assert_eq!(memory.pending().await.unwrap(), 1);

    let outcomes = extract(&memory, |task| {
        assert_eq!(task.turns.len(), 3);
        vec![
            claim(
                Speaker::User,
                Act::Decide,
                project("Heron"),
                "database",
                tech("PostgreSQL 18"),
                (&ev[0], "we're going with PostgreSQL 18 as the database"),
            ),
            // Not verbatim.
            claim(
                Speaker::User,
                Act::Decide,
                project("Heron"),
                "database",
                tech("PostgreSQL 18"),
                (&ev[0], "we chose PostgreSQL 18"),
            ),
            // The assistant's words put in the user's mouth.
            claim(
                Speaker::User,
                Act::Decide,
                project("Heron"),
                "cache",
                tech("Redis"),
                (&ev[1], "cache hot rows in Redis"),
            ),
            // A value that is not in the quote.
            claim(
                Speaker::User,
                Act::Assert,
                project("Heron"),
                "rate_limit",
                Object::Value("500".into()),
                (&ev[2], "The API rate limit for Heron is 400 requests per minute"),
            ),
            // The right value, copied from the quote.
            claim(
                Speaker::User,
                Act::Assert,
                project("Heron"),
                "rate_limit",
                Object::Value("400".into()),
                (&ev[2], "The API rate limit for Heron is 400 requests per minute"),
            ),
            // An entity where the predicate takes a value.
            claim(
                Speaker::User,
                Act::Assert,
                project("Heron"),
                "rate_limit",
                tech("400"),
                (&ev[2], "400 requests per minute"),
            ),
        ]
    })
    .await;
    let status: Vec<&str> = outcomes.iter().map(|o| o.status.as_str()).collect();
    assert_eq!(
        status,
        ["accepted", "rejected", "rejected", "rejected", "accepted", "rejected"],
        "{outcomes:#?}"
    );
    assert!(outcomes[2].reason.as_ref().unwrap().contains("not the speaker's own"));
    assert_eq!(memory.pending().await.unwrap(), 0, "the task's turns are processed");

    let heron = subject_id(&memory, "Heron").await;
    let now = memory.beliefs(&[heron], &[], When::Now).await.unwrap();
    let by_predicate: BTreeMap<&str, &str> = now.iter().map(|b| (b.predicate.as_str(), b.value.as_str())).collect();
    assert_eq!(
        by_predicate,
        BTreeMap::from([("database", "PostgreSQL 18"), ("rate_limit", "400")])
    );
    let db = now.iter().find(|b| b.predicate == "database").unwrap();
    assert_eq!(db.text, "Heron uses PostgreSQL 18 as its database");
    assert_eq!((db.basis.as_str(), db.lifecycle.as_str()), ("stated", "current"));
    assert_eq!(db.sources[0].quote, "we're going with PostgreSQL 18 as the database");
    assert_eq!(db.sources[0].via.as_deref(), Some("claude-code"));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_change_supersedes_and_history_stays_answerable(pool: PgPool) {
    let a = say(
        &pool,
        "c1",
        "codex",
        day(0),
        &[(AuthorRole::User, "Let's keep Quill's data in SQLite.")],
    )
    .await;
    let b = say(
        &pool,
        "c2",
        "chatgpt",
        day(30),
        &[(AuthorRole::User, "We've moved Quill off SQLite and onto MongoDB.")],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    extract(&memory, |task| {
        if task.turns[0].evidence_id == a[0] {
            vec![claim(
                Speaker::User,
                Act::Decide,
                project("Quill"),
                "database",
                tech("SQLite"),
                (&a[0], "keep Quill's data in SQLite"),
            )]
        } else {
            vec![claim(
                Speaker::User,
                Act::Decide,
                project("Quill"),
                "database",
                tech("MongoDB"),
                (&b[0], "onto MongoDB"),
            )]
        }
    })
    .await;
    let quill = subject_id(&memory, "Quill").await;
    let value = |items: Vec<orbit_memory::BeliefItem>| items.into_iter().map(|b| b.value).collect::<Vec<_>>();
    assert_eq!(
        value(memory.beliefs(&[quill], &[], When::Now).await.unwrap()),
        ["MongoDB"]
    );
    assert_eq!(
        value(memory.beliefs(&[quill], &[], When::First).await.unwrap()),
        ["SQLite"]
    );
    assert_eq!(
        value(memory.beliefs(&[quill], &[], When::AsOf(day(10))).await.unwrap()),
        ["SQLite"]
    );
    let history = memory.beliefs(&[quill], &[], When::All).await.unwrap();
    assert_eq!(
        history
            .iter()
            .map(|b| (b.value.as_str(), b.lifecycle.as_str()))
            .collect::<Vec<_>>(),
        [("SQLite", "superseded"), ("MongoDB", "current")]
    );
    assert_eq!(history[0].valid_to, Some(day(30)));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_correction_through_another_client_replaces_the_value_from_the_start(pool: PgPool) {
    let a = say(
        &pool,
        "c1",
        "claude-code",
        day(0),
        &[(
            AuthorRole::User,
            "The API rate limit for Ember is 100 requests per minute.",
        )],
    )
    .await;
    let b = say(
        &pool,
        "c2",
        "codex",
        day(2),
        &[(
            AuthorRole::User,
            "Correction on Ember: the API rate limit is 200 requests per minute, not 100. I had it wrong.",
        )],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    extract(&memory, |task| {
        if task.turns[0].evidence_id == a[0] {
            vec![claim(
                Speaker::User,
                Act::Assert,
                project("Ember"),
                "rate_limit",
                Object::Value("100".into()),
                (&a[0], "rate limit for Ember is 100 requests per minute"),
            )]
        } else {
            vec![claim(
                Speaker::User,
                Act::Correct,
                project("Ember"),
                "rate_limit",
                Object::Value("200".into()),
                (&b[0], "the API rate limit is 200 requests per minute, not 100"),
            )]
        }
    })
    .await;
    let ember = subject_id(&memory, "Ember").await;
    let now = memory.beliefs(&[ember], &[], When::Now).await.unwrap();
    assert_eq!(now.iter().map(|b| b.value.as_str()).collect::<Vec<_>>(), ["200"]);
    // The old value was never right, so even as of day 1 the answer is the corrected one.
    let before = memory.beliefs(&[ember], &[], When::AsOf(day(1))).await.unwrap();
    assert_eq!(before.iter().map(|b| b.value.as_str()).collect::<Vec<_>>(), ["200"]);
    let history = memory.beliefs(&[ember], &[], When::All).await.unwrap();
    assert!(history.iter().any(|b| b.value == "100" && b.lifecycle == "retracted"));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn an_assistant_suggestion_is_not_a_decision_until_the_user_ratifies_it(pool: PgPool) {
    let ev = say(
        &pool,
        "hosting",
        "chatgpt",
        day(0),
        &[
            (AuthorRole::User, "Where should I host Basalt? I haven't decided yet."),
            (
                AuthorRole::Assistant,
                "For hosting Basalt, you could use Fly.io: it keeps operations simple.",
            ),
            (AuthorRole::User, "hmm, maybe. Let me think about it."),
        ],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    let suggestion = claim(
        Speaker::Assistant,
        Act::Propose,
        project("Basalt"),
        "hosting",
        tech("Fly.io"),
        (&ev[1], "you could use Fly.io"),
    );
    extract(&memory, |_| vec![suggestion.clone()]).await;
    let basalt = subject_id(&memory, "Basalt").await;
    assert!(
        memory.beliefs(&[basalt], &[], When::Now).await.unwrap().is_empty(),
        "a suggestion is not a belief"
    );
    let undecided = memory.undecided(&[basalt], &[]).await.unwrap();
    assert_eq!(undecided.len(), 1);
    assert_eq!(
        (undecided[0].2.as_str(), undecided[0].3.role.as_str()),
        ("Fly.io", "assistant")
    );

    let yes = say(
        &pool,
        "hosting-2",
        "chatgpt",
        day(3),
        &[(AuthorRole::User, "OK, let's go with that for Basalt.")],
    )
    .await;
    extract(&memory, |_| {
        let mut ratify = claim(
            Speaker::User,
            Act::Ratify,
            project("Basalt"),
            "hosting",
            tech("Fly.io"),
            (&yes[0], "let's go with that for Basalt"),
        );
        ratify.referenced = vec![QuoteRef {
            evidence_id: ev[1].clone(),
            text: "you could use Fly.io".into(),
        }];
        vec![ratify]
    })
    .await;
    let now = memory.beliefs(&[basalt], &[], When::Now).await.unwrap();
    assert_eq!(
        now.iter()
            .map(|b| (b.value.as_str(), b.standing.as_str()))
            .collect::<Vec<_>>(),
        [("Fly.io", "confirmed")]
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_later_turn_need_not_repeat_the_subject_to_change_it(pool: PgPool) {
    let ev = say(
        &pool,
        "lumen",
        "claude-code",
        day(0),
        &[
            (
                AuthorRole::User,
                "I'm starting Lumen, a reading tracker. I'll write it in Go.",
            ),
            (
                AuthorRole::User,
                "Actually let's use Kotlin instead of Go, I want to learn it.",
            ),
        ],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    let outcomes = extract(&memory, |_| {
        vec![
            claim(
                Speaker::User,
                Act::Decide,
                project("Lumen"),
                "language",
                tech("Go"),
                (&ev[0], "I'll write it in Go"),
            ),
            claim(
                Speaker::User,
                Act::Decide,
                project("Lumen"),
                "language",
                tech("Kotlin"),
                (&ev[1], "let's use Kotlin instead of Go"),
            ),
        ]
    })
    .await;
    assert!(
        outcomes.iter().all(|o| o.explicitness.as_deref() == Some("explicit")),
        "{outcomes:#?}"
    );
    let lumen = subject_id(&memory, "Lumen").await;
    let now = memory.beliefs(&[lumen], &[], When::Now).await.unwrap();
    assert_eq!(now.iter().map(|b| b.value.as_str()).collect::<Vec<_>>(), ["Kotlin"]);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_bound_repository_gets_its_project_brief(pool: PgPool) {
    let ev = say(
        &pool,
        "heron",
        "codex",
        day(0),
        &[
            (
                AuthorRole::User,
                "For Heron we're going with PostgreSQL 18 as the database.",
            ),
            (
                AuthorRole::User,
                "I deployed Heron to production with `flyctl deploy --app heron-prod` and it worked.",
            ),
            (AuthorRole::Assistant, "For hosting Heron, you could use Render."),
        ],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    extract(&memory, |_| {
        let mut deploy = claim(
            Speaker::User,
            Act::Assert,
            project("Heron"),
            "deploy_command",
            Object::Value("flyctl deploy --app heron-prod".into()),
            (
                &ev[1],
                "I deployed Heron to production with `flyctl deploy --app heron-prod` and it worked.",
            ),
        );
        deploy.scope = [("environment".to_string(), "production".to_string())].into();
        vec![
            claim(
                Speaker::User,
                Act::Decide,
                project("Heron"),
                "database",
                tech("PostgreSQL 18"),
                (&ev[0], "PostgreSQL 18 as the database"),
            ),
            deploy,
            claim(
                Speaker::Assistant,
                Act::Propose,
                project("Heron"),
                "hosting",
                tech("Render"),
                (&ev[2], "you could use Render"),
            ),
        ]
    })
    .await;

    let hints = orbit_memory::ProjectHints {
        name: Some("Heron".into()),
        git_remote: Some("git@github.com:owner/heron.git".into()),
        ..Default::default()
    };
    memory.bind_project("Heron", &hints).await.unwrap();
    let by_remote = orbit_memory::ProjectHints {
        git_remote: Some("GIT@github.com:owner/heron".into()),
        ..Default::default()
    };
    let (id, name) = memory
        .resolve_project(&by_remote)
        .await
        .unwrap()
        .expect("resolved by the remote");
    assert_eq!(name, "Heron");

    let brief = memory.brief(id, &name).await.unwrap();
    let titles: Vec<&str> = brief.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Stack", "Commands"]);
    assert!(
        brief
            .sections
            .iter()
            .flat_map(|s| &s.lines)
            .all(|l| l.cites.iter().all(|c| c.starts_with("bl_")))
    );
    let md = brief.to_markdown();
    assert!(
        md.contains("Heron is deployed with flyctl deploy --app heron-prod (environment: production)"),
        "{md}"
    );
    assert!(md.contains("## Proposed, not decided") && md.contains("Render"), "{md}");
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_checkpoint_hands_work_to_the_next_agent(pool: PgPool) {
    let memory = Memory::new(pool.clone(), TENANT);
    let hints = orbit_memory::ProjectHints {
        name: Some("Heron".into()),
        folder: Some("/src/heron".into()),
        ..Default::default()
    };
    let project = memory.bind_project("Heron", &hints).await.unwrap();
    let saved = memory
        .checkpoint(&orbit_memory::CheckpointRequest {
            summary: "Migrations run; the API tests still fail on auth.".into(),
            next_steps: vec!["fix the token refresh test".into()],
            decisions: vec!["keep sqlx over diesel".into()],
            artefacts: vec!["branch auth-refresh".into()],
            project: Some(orbit_memory::ProjectHints {
                folder: Some("/src/heron/".into()),
                ..Default::default()
            }),
            client: Some("codex".into()),
        })
        .await
        .unwrap();
    assert_eq!(saved.project.as_deref(), Some("Heron"));
    let latest = memory.checkpoints(project, 5).await.unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].next_steps, ["fix the token refresh test"]);

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(TENANT.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let integrity: String = sqlx::query_scalar(
        "select e.integrity::text from checkpoint c join evidence e using (tenant_id, evidence_id) limit 1",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(integrity, "agent", "an agent's account, never the user's word");
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn an_assistant_repeating_a_served_belief_adds_no_support(pool: PgPool) {
    let ev = say(
        &pool,
        "c1",
        "claude-code",
        day(0),
        &[(
            AuthorRole::User,
            "For Heron we're going with PostgreSQL 18 as the database.",
        )],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    extract(&memory, |_| {
        vec![claim(
            Speaker::User,
            Act::Decide,
            project("Heron"),
            "database",
            tech("PostgreSQL 18"),
            (&ev[0], "PostgreSQL 18 as the database"),
        )]
    })
    .await;
    let heron = subject_id(&memory, "Heron").await;
    let served = memory.beliefs(&[heron], &[], When::Now).await.unwrap();
    memory.disclosed(&[served[0].id.clone()]).await.unwrap();

    let echo = say(
        &pool,
        "c2",
        "codex",
        day(1),
        &[(
            AuthorRole::Assistant,
            "As noted, Heron uses PostgreSQL 18 as its database.",
        )],
    )
    .await;
    let outcomes = extract(&memory, |_| {
        vec![claim(
            Speaker::Assistant,
            Act::Assert,
            project("Heron"),
            "database",
            tech("PostgreSQL 18"),
            (&echo[0], "Heron uses PostgreSQL 18 as its database"),
        )]
    })
    .await;
    assert_eq!(outcomes[0].status, "accepted", "recorded, as an echo");
    let after = memory.beliefs(&[heron], &[], When::Now).await.unwrap();
    assert_eq!(after[0].id, served[0].id, "the belief did not change");
    assert_eq!(after[0].sources.len(), 1, "the echo is not a second source");
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn similar_names_are_judged_and_linked_without_merging(pool: PgPool) {
    let ev = say(
        &pool,
        "c1",
        "codex",
        day(0),
        &[
            (
                AuthorRole::User,
                "For Heron we're going with PostgreSQL 18 as the database.",
            ),
            (AuthorRole::User, "Quill keeps its data in Postgres too."),
        ],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    extract(&memory, |_| {
        vec![
            claim(
                Speaker::User,
                Act::Decide,
                project("Heron"),
                "database",
                tech("PostgreSQL 18"),
                (&ev[0], "PostgreSQL 18 as the database"),
            ),
            claim(
                Speaker::User,
                Act::Assert,
                project("Quill"),
                "database",
                tech("Postgres"),
                (&ev[1], "Quill keeps its data in Postgres"),
            ),
        ]
    })
    .await;
    let task = memory
        .next_consolidation("test")
        .await
        .unwrap()
        .expect("a pair of names");
    assert_eq!(task.kind, "entity");
    assert!(memory.next_consolidation("other").await.unwrap().is_none());
    assert!(
        memory
            .complete_consolidation(&task.task_id, "other", &[])
            .await
            .is_err()
    );
    let names: Vec<&str> = task.pairs[0].iter().map(|s| s.text.as_str()).collect();
    assert!(
        names.contains(&"Postgres") && names.contains(&"PostgreSQL 18"),
        "{names:?}"
    );
    let out = memory
        .complete_consolidation(
            &task.task_id,
            "test",
            &[orbit_memory::Judgment {
                pair: 0,
                verdict: "same".into(),
                statement: None,
            }],
        )
        .await
        .unwrap();
    assert_eq!(out[0].status, "accepted");
    assert!(
        memory.next_consolidation("test").await.unwrap().is_none(),
        "nothing left to ask"
    );
    let heron = subject_id(&memory, "Heron").await;
    let now = memory.beliefs(&[heron], &[], When::Now).await.unwrap();
    assert_eq!(now[0].value, "PostgreSQL 18", "a link, not a merge: names are kept");
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn intentions_come_up_when_their_trigger_does(pool: PgPool) {
    let memory = Memory::new(pool.clone(), TENANT);
    let intend = |what: &str, quote: &str, project: Option<&str>, entity: Option<&str>, due: Option<DateTime<Utc>>| {
        orbit_memory::IntendRequest {
            what: what.into(),
            user_quote: quote.into(),
            project: project.map(String::from),
            entity: entity.map(String::from),
            due,
            client: Some("test".into()),
        }
    };
    let upgrade = memory
        .intend(&intend(
            "upgrade sqlx before the release",
            "remind me to upgrade sqlx before the release",
            Some("Heron"),
            None,
            None,
        ))
        .await
        .unwrap();
    memory
        .intend(&intend(
            "ask Asha about the audit",
            "I need to ask Asha about the audit",
            None,
            Some("Asha"),
            None,
        ))
        .await
        .unwrap();
    memory
        .intend(&intend(
            "renew the domain",
            "I must renew the domain",
            None,
            None,
            Some(day(-1)),
        ))
        .await
        .unwrap();
    assert!(
        memory
            .intend(&intend("buy milk", "remind me to renew the domain", None, None, None))
            .await
            .is_err(),
        "`what` must be quoted"
    );

    let reasons = |items: Vec<orbit_memory::IntentionItem>| {
        let mut r: Vec<(String, String)> = items
            .into_iter()
            .map(|i| (i.what, i.reason.unwrap_or_default()))
            .collect();
        r.sort();
        r
    };
    let elsewhere = memory.intentions(Some("Quill"), &[], false).await.unwrap();
    assert_eq!(
        reasons(elsewhere),
        [("renew the domain".to_string(), "due".to_string())]
    );
    let on_heron = memory.intentions(Some("Heron"), &["Asha".into()], false).await.unwrap();
    assert_eq!(on_heron.len(), 3);
    assert!(
        on_heron
            .iter()
            .any(|i| i.what == "upgrade sqlx before the release" && i.reason.as_deref() == Some("project"))
    );

    memory
        .close_intention(&upgrade.id, orbit_memory::IntentionStatus::Done)
        .await
        .unwrap();
    assert_eq!(
        memory.intentions(Some("Heron"), &[], false).await.unwrap().len(),
        1,
        "a closed one no longer comes up"
    );
    assert!(
        memory
            .close_intention(&upgrade.id, orbit_memory::IntentionStatus::Done)
            .await
            .is_err()
    );

    // From extraction: the user saying it in a conversation opens one too.
    let ev = say(
        &pool,
        "c1",
        "codex",
        day(0),
        &[(
            AuthorRole::User,
            "Next week I plan to write the migration guide for Quill.",
        )],
    )
    .await;
    extract(&memory, |_| {
        let mut c = claim(
            Speaker::User,
            Act::Plan,
            EntityRef {
                name: "me".into(),
                kind: "self".into(),
            },
            "intends",
            Object::Value("write the migration guide for Quill".into()),
            (&ev[0], "I plan to write the migration guide for Quill"),
        );
        c.scope = [("project".to_string(), "Quill".to_string())].into();
        vec![c]
    })
    .await;
    let on_quill = memory.intentions(Some("Quill"), &[], false).await.unwrap();
    assert!(
        on_quill
            .iter()
            .any(|i| i.what == "write the migration guide for Quill" && i.reason.as_deref() == Some("project"))
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn an_older_claim_arriving_late_still_links_the_versions(pool: PgPool) {
    let a = say(
        &pool,
        "old",
        "codex",
        day(0),
        &[(AuthorRole::User, "Let's keep Quill's data in SQLite.")],
    )
    .await;
    let b = say(
        &pool,
        "new",
        "chatgpt",
        day(30),
        &[(AuthorRole::User, "We've moved Quill off SQLite and onto MongoDB.")],
    )
    .await;
    let id = |ev: &str| Uuid::parse_str(ev.strip_prefix("ev_").unwrap()).unwrap();
    let memory = Memory::new(pool.clone(), TENANT);
    // The newer statement is extracted first, as happens when it is the more salient one.
    for (ev, value, quote) in [
        (&b[0], "MongoDB", "onto MongoDB"),
        (&a[0], "SQLite", "keep Quill's data in SQLite"),
    ] {
        let outcomes = memory
            .submit(
                "test-client",
                &[id(ev)],
                &[claim(
                    Speaker::User,
                    Act::Decide,
                    project("Quill"),
                    "database",
                    tech(value),
                    (ev, quote),
                )],
            )
            .await
            .unwrap();
        assert_eq!(outcomes[0].status, "accepted", "{outcomes:?}");
    }
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(TENANT.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let links: Vec<String> = sqlx::query_scalar(
        "select l->>'kind' from belief b, jsonb_array_elements(b.links) l
         where b.predicate = 'database' and b.lifecycle = 'current' and upper_inf(b.believed)",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        links,
        ["supersedes"],
        "the current version points at the one it replaced"
    );
}
