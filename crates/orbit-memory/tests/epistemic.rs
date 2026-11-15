//! The two bases that do not come from a person speaking: `observed` (a file in the user's own
//! repository) and `inferred` (Orbit's own generalisation over repeated choices). Needs PostgreSQL.

use chrono::{DateTime, Duration, TimeZone, Utc};
use orbit_core::{Access, AuthorRole, Integrity, Mask, Sensitivity};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use orbit_memory::{
    Act, ClaimProposal, ConsolidationTask, EntityRef, Judgment, Memory, Object, ProjectHints, QuoteRef, Speaker, When,
};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

const TENANT: Uuid = Uuid::from_u128(0xe915);

fn day(n: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 4, 1, 10, 0, 0).unwrap() + Duration::days(n)
}

/// Appends one source of turns, optionally inside a project; returns the turns' `ev_…` ids.
async fn record(
    pool: &PgPool,
    name: &str,
    project: Option<Uuid>,
    at: DateTime<Utc>,
    turns: &[(AuthorRole, Integrity, &str)],
) -> Vec<String> {
    let ledger = Ledger::new(pool.clone(), TENANT);
    let source = ledger
        .upsert_source_in(
            &SourceSpec {
                kind: "conversation".into(),
                external_ref: name.into(),
                app: Some("test".into()),
                model: None,
                title: Some(name.into()),
                meta: Default::default(),
            },
            project,
        )
        .await
        .unwrap();
    let events: Vec<_> = turns
        .iter()
        .enumerate()
        .map(|(i, (author, integrity, text))| {
            admit(IncomingEvent {
                seq: i as i32,
                author_role: *author,
                author_ref: (*author == AuthorRole::Tool).then(|| "file".into()),
                occurred_at: at + Duration::minutes(i as i64),
                content: (*text).into(),
                idempotency_key: format!("{name}:{i}"),
                integrity: *integrity,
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

fn assert_db(speaker: Speaker, act: Act, project: &str, value: &str, quote: (&str, &str)) -> ClaimProposal {
    ClaimProposal {
        speaker,
        act,
        subject: EntityRef {
            name: project.into(),
            kind: "project".into(),
        },
        predicate: "database".into(),
        object: Object::Entity(EntityRef {
            name: value.into(),
            kind: "technology".into(),
        }),
        negated: false,
        scope: BTreeMap::new(),
        quotes: vec![QuoteRef {
            evidence_id: quote.0.into(),
            text: quote.1.into(),
        }],
        referenced: vec![],
    }
}

/// Runs every extraction task, answering each turn with `propose`.
async fn extract(memory: &Memory, mut propose: impl FnMut(&str, &str, &str) -> Option<ClaimProposal>) -> Vec<String> {
    let mut statuses = Vec::new();
    while let Some(task) = memory.next_task("test").await.unwrap() {
        let proposals: Vec<_> = task
            .turns
            .iter()
            .filter_map(|t| propose(&t.evidence_id, &t.speaker, &t.text))
            .collect();
        let out = memory
            .complete_task(&task.task_id, "test", &proposals, &[])
            .await
            .unwrap();
        statuses.extend(out.outcomes.into_iter().map(|o| o.reason.unwrap_or(o.status)));
    }
    statuses
}

async fn subject(memory: &Memory, name: &str) -> Uuid {
    memory
        .mentioned(name)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.name == name)
        .unwrap()
        .entity_id
}

async fn me(memory: &Memory) -> Uuid {
    memory
        .mentioned("I")
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.kind == "self")
        .expect("the owner")
        .entity_id
}

/// Answers consolidation tasks until an induce task comes up, judging pairs unrelated.
async fn next_induce(memory: &Memory) -> Option<ConsolidationTask> {
    while let Some(task) = memory.next_consolidation("test").await.unwrap() {
        if task.kind == "induce" {
            return Some(task);
        }
        let verdict = if task.kind == "associate" {
            "unrelated"
        } else {
            "different"
        };
        let judgments: Vec<Judgment> = (0..task.pairs.len())
            .map(|pair| Judgment {
                pair,
                verdict: verdict.into(),
                statement: None,
            })
            .collect();
        memory
            .complete_consolidation(&task.task_id, "test", &judgments)
            .await
            .unwrap();
    }
    None
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_file_from_the_users_repository_is_observed(pool: PgPool) {
    let file = record(
        &pool,
        "heron/config.toml",
        None,
        day(0),
        &[(
            AuthorRole::Tool,
            Integrity::UserArtifact,
            "# Heron service settings\n[storage]\ndatabase = \"SQLite\"",
        )],
    )
    .await;
    // Tool output inside an agent session is not offered at all; a session's own words are.
    let session = record(
        &pool,
        "quill session",
        None,
        day(0),
        &[
            (AuthorRole::User, Integrity::UserDirect, "What database does Quill use?"),
            (AuthorRole::Tool, Integrity::Agent, "Quill: database = Redis"),
        ],
    )
    .await;
    let memory = Memory::new(pool.clone(), TENANT);
    let mut seen = Vec::new();
    let out = extract(&memory, |ev, speaker, _| {
        seen.push((ev.to_string(), speaker.to_string()));
        (ev == file[0]).then(|| {
            assert_db(
                Speaker::Tool,
                Act::Assert,
                "Heron",
                "SQLite",
                (ev, "database = \"SQLite\""),
            )
        })
    })
    .await;
    assert_eq!(out, ["accepted"]);
    assert!(seen.contains(&(file[0].clone(), "tool".to_string())), "{seen:?}");
    assert!(
        !seen.iter().any(|(ev, _)| *ev == session[1]),
        "agent tool output is not a file"
    );

    let heron = subject(&memory, "Heron").await;
    let b = memory.beliefs(&[heron], &[], When::Now).await.unwrap();
    assert_eq!(
        (b[0].basis.as_str(), b[0].integrity.as_str()),
        ("observed", "user_artifact")
    );
    assert_eq!(b[0].sources[0].role, "tool");
    assert!(b[0].servable());

    // A file states what is so; it decides nothing, and its words are not the user's.
    let more = record(
        &pool,
        "wren/config.toml",
        None,
        day(1),
        &[(
            AuthorRole::Tool,
            Integrity::UserArtifact,
            "# Wren\ndatabase = \"DuckDB\"",
        )],
    )
    .await;
    let out = extract(&memory, |ev, _, _| {
        (ev == more[0]).then(|| {
            assert_db(
                Speaker::Tool,
                Act::Decide,
                "Wren",
                "DuckDB",
                (ev, "database = \"DuckDB\""),
            )
        })
    })
    .await;
    assert!(out[0].contains("only `assert`"), "{out:?}");
    let ok = memory
        .submit(
            "test",
            &[more[0].strip_prefix("ev_").unwrap().parse().unwrap()],
            &[assert_db(
                Speaker::User,
                Act::Assert,
                "Wren",
                "DuckDB",
                (&more[0], "database = \"DuckDB\""),
            )],
        )
        .await
        .unwrap();
    assert_eq!(ok[0].status, "rejected", "a file's words are not the user's");
}

/// Three projects on PostgreSQL in the user's words, over `days`; returns their entity ids.
async fn three_choices(pool: &PgPool, days: [i64; 3], projects: [Option<Uuid>; 3]) -> Memory {
    let memory = Memory::new(pool.clone(), TENANT);
    for ((name, d), project) in ["Heron", "Quill", "Wren"].into_iter().zip(days).zip(projects) {
        let ev = record(
            pool,
            &format!("{name} planning"),
            project,
            day(d),
            &[(
                AuthorRole::User,
                Integrity::UserDirect,
                &format!("{name} will keep its data in PostgreSQL as the database."),
            )],
        )
        .await;
        let out = extract(&memory, |e, _, _| {
            (e == ev[0]).then(|| {
                assert_db(
                    Speaker::User,
                    Act::Decide,
                    name,
                    "PostgreSQL",
                    (e, "PostgreSQL as the database"),
                )
            })
        })
        .await;
        assert_eq!(out, ["accepted"]);
    }
    memory
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn repeated_choices_become_an_inferred_belief_that_waits_for_confirmation(pool: PgPool) {
    let memory = three_choices(&pool, [0, 0, 3], [None; 3]).await;
    let task = next_induce(&memory).await.expect("a pattern to judge");
    assert_eq!(task.patterns.len(), 1);
    assert_eq!(
        (task.patterns[0].choice.as_str(), task.patterns[0].value.as_str()),
        ("database", "PostgreSQL")
    );
    assert_eq!(task.patterns[0].beliefs.len(), 3);

    let bad = memory
        .complete_consolidation(
            &task.task_id,
            "test",
            &[
                Judgment {
                    pair: 0,
                    verdict: "related".into(),
                    statement: None,
                },
                Judgment {
                    pair: 3,
                    verdict: "pattern".into(),
                    statement: None,
                },
            ],
        )
        .await
        .unwrap();
    assert!(bad.iter().all(|o| o.status == "rejected"), "{bad:?}");
    let task = next_induce(&memory).await.expect("still unjudged");
    let out = memory
        .complete_consolidation(
            &task.task_id,
            "test",
            &[Judgment {
                pair: 0,
                verdict: "pattern".into(),
                statement: None,
            }],
        )
        .await
        .unwrap();
    assert_eq!(out[0].status, "accepted", "{out:?}");
    assert!(next_induce(&memory).await.is_none(), "judged once");

    let owner = me(&memory).await;
    let tendency = memory
        .beliefs(&[owner], &["tends_to_choose".into()], When::Now)
        .await
        .unwrap();
    assert_eq!(tendency.len(), 1);
    let t = &tendency[0];
    assert_eq!((t.basis.as_str(), t.standing.as_str()), ("inferred", "unconfirmed"));
    assert_eq!(t.value, "PostgreSQL");
    assert_eq!(t.scope.get("about").map(String::as_str), Some("database"));
    assert_eq!(t.sources.len(), 3, "the user's three statements are its anchors");
    assert!(t.sources.iter().all(|s| s.role == "user"));
    assert!(!t.servable(), "not a fact until the owner confirms it");
    assert!(t.text.contains("tends to choose PostgreSQL as database"), "{}", t.text);
    assert_eq!(
        memory.reviews_waiting().await.unwrap(),
        1,
        "it waits in the review queue"
    );

    // The context brief leaves it out.
    let ctx = orbit_memory::api::context(
        &memory,
        &orbit_memory::api::ContextRequest {
            task: "start a new service for me".into(),
            project: Some(ProjectHints::default()),
            since: None,
            budget_tokens: 2000,
        },
    )
    .await
    .unwrap();
    assert!(ctx.about_user.iter().all(|b| b.predicate != "tends_to_choose"));

    // Quill moves to SQLite: two projects left, so the inference goes.
    let ev = record(
        &pool,
        "quill later",
        None,
        day(9),
        &[(
            AuthorRole::User,
            Integrity::UserDirect,
            "Quill now uses SQLite as the database instead.",
        )],
    )
    .await;
    extract(&memory, |e, _, _| {
        (e == ev[0]).then(|| {
            assert_db(
                Speaker::User,
                Act::Decide,
                "Quill",
                "SQLite",
                (e, "SQLite as the database"),
            )
        })
    })
    .await;
    assert_eq!(memory.refresh_inferences().await.unwrap(), 1);
    let now = memory
        .beliefs(&[owner], &["tends_to_choose".into()], When::Now)
        .await
        .unwrap();
    assert!(now.is_empty(), "{now:?}");
    assert_eq!(memory.reviews_waiting().await.unwrap(), 0);
    assert_eq!(memory.refresh_inferences().await.unwrap(), 0, "nothing left to retract");
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn one_burst_is_not_a_habit_and_a_coincidence_is_not_asked_again(pool: PgPool) {
    let memory = three_choices(&pool, [0, 0, 0], [None; 3]).await;
    assert!(next_induce(&memory).await.is_none(), "all on one day");

    let ev = record(
        &pool,
        "kestrel planning",
        None,
        day(4),
        &[(
            AuthorRole::User,
            Integrity::UserDirect,
            "Kestrel will keep its data in PostgreSQL as the database.",
        )],
    )
    .await;
    extract(&memory, |e, _, _| {
        (e == ev[0]).then(|| {
            assert_db(
                Speaker::User,
                Act::Decide,
                "Kestrel",
                "PostgreSQL",
                (e, "PostgreSQL as the database"),
            )
        })
    })
    .await;
    let task = next_induce(&memory).await.expect("a second day makes it a candidate");
    assert_eq!(task.patterns[0].beliefs.len(), 4);
    let out = memory
        .complete_consolidation(
            &task.task_id,
            "test",
            &[Judgment {
                pair: 0,
                verdict: "coincidence".into(),
                statement: None,
            }],
        )
        .await
        .unwrap();
    assert_eq!(out[0].status, "accepted");
    assert!(next_induce(&memory).await.is_none());
    let owner = memory
        .mentioned("I")
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.kind == "self");
    if let Some(owner) = owner {
        let b = memory
            .beliefs(&[owner.entity_id], &["tends_to_choose".into()], When::All)
            .await
            .unwrap();
        assert!(b.is_empty());
    }
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn an_inference_across_projects_is_hidden_from_a_grant_that_sees_one(pool: PgPool) {
    let owner = Memory::new(pool.clone(), TENANT);
    let mut ids = Vec::new();
    for name in ["Heron", "Quill", "Wren"] {
        ids.push(
            owner
                .bind_project(
                    name,
                    &ProjectHints {
                        folder: Some(format!("/work/{}", name.to_lowercase())),
                        ..Default::default()
                    },
                )
                .await
                .unwrap(),
        );
    }
    let memory = three_choices(&pool, [0, 1, 2], [Some(ids[0]), Some(ids[1]), Some(ids[2])]).await;
    let grant = |projects: Vec<Uuid>| {
        memory.with_access(Access::Grant(Mask {
            grant_id: Uuid::from_u128(7),
            projects: Some(projects),
            include_general: true,
            ceiling: Sensitivity::Personal,
        }))
    };
    // A client that sees one project is never offered the pattern.
    assert!(next_induce(&grant(vec![ids[0]])).await.is_none());
    let task = next_induce(&owner).await.expect("the owner sees all three");
    owner
        .complete_consolidation(
            &task.task_id,
            "test",
            &[Judgment {
                pair: 0,
                verdict: "pattern".into(),
                statement: None,
            }],
        )
        .await
        .unwrap();
    let self_id = me(&owner).await;
    let read = |m: Memory| async move {
        m.beliefs(&[self_id], &["tends_to_choose".into()], When::Now)
            .await
            .unwrap()
            .len()
    };
    assert_eq!(read(owner.clone()).await, 1);
    assert_eq!(read(grant(ids.clone())).await, 1, "a grant over all three sees it");
    assert_eq!(read(grant(vec![ids[0], ids[1]])).await, 0, "two of three do not");
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(TENANT.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let supports: i64 = sqlx::query_scalar("select count(*) from claim_support")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(supports, 3, "the derivation is recorded");
}
