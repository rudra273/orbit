//! Episodes end to end: segmentation, tiers, the extraction queue over them, promotion and
//! boundaries reported by a client. Needs PostgreSQL.

use chrono::{DateTime, Duration, TimeZone, Utc};
use orbit_core::{AuthorRole, Integrity, Sensitivity};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use orbit_memory::Memory;
use sqlx::PgPool;
use uuid::Uuid;

const TENANT: Uuid = Uuid::from_u128(0xe91);
const U: AuthorRole = AuthorRole::User;
const A: AuthorRole = AuthorRole::Assistant;

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 4, 2, 9, 0, 0).unwrap()
}

/// Appends turns to a conversation from `first_seq`, a minute apart; returns their ids.
async fn append(pool: &PgPool, conversation: &str, first_seq: i32, turns: &[(AuthorRole, &str)]) -> Vec<Uuid> {
    let ledger = Ledger::new(pool.clone(), TENANT);
    let source = ledger
        .upsert_source(&SourceSpec {
            kind: "conversation".into(),
            external_ref: conversation.into(),
            app: Some("claude-code".into()),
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
            let seq = first_seq + i as i32;
            admit(IncomingEvent {
                seq,
                author_role: *author,
                author_ref: None,
                occurred_at: start() + Duration::minutes(i64::from(seq)),
                content: (*text).into(),
                idempotency_key: format!("{conversation}:{seq}"),
                integrity: if *author == U {
                    Integrity::UserDirect
                } else {
                    Integrity::Agent
                },
                sensitivity: Sensitivity::Work,
            })
            .unwrap()
        })
        .collect();
    let appended = ledger.append_batch(source, &events).await.unwrap();
    appended.into_iter().map(|a| a.evidence_id.0).collect()
}

/// A conversation's episodes as (first seq, last seq, tier, why it starts there, processed up to).
async fn episodes(pool: &PgPool, conversation: &str) -> Vec<(i32, i32, i16, String, i32)> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(TENANT.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query_as(
        "select p.seq_from, p.seq_to, p.tier, p.boundary, p.done_seq from episode p
         join source s on s.tenant_id = p.tenant_id and s.source_id = p.source_id
         where s.external_ref = $1 order by p.seq_from",
    )
    .bind(conversation)
    .fetch_all(&mut *tx)
    .await
    .unwrap()
}

const RETRIES: &[(AuthorRole, &str)] = &[
    (U, "How should a retry loop with exponential backoff and jitter look?"),
    (
        A,
        "Double the retry backoff after each failure and add jitter so retries do not line up.",
    ),
    (U, "What backoff cap makes sense for that retry loop?"),
    (
        A,
        "Cap the retry backoff at thirty seconds and keep the jitter on every retry.",
    ),
];
const DECISION: &[(AuthorRole, &str)] = &[
    (
        U,
        "For Heron we're going with PostgreSQL as the database, hosted in Frankfurt.",
    ),
    (
        A,
        "Noted: Heron keeps its data in PostgreSQL, with the database hosted in Frankfurt.",
    ),
];

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn chatter_waits_until_it_is_recalled_and_a_decision_goes_first(pool: PgPool) {
    let memory = Memory::new(pool.clone(), TENANT);
    let mut ids = append(&pool, "mixed", 0, RETRIES).await;
    ids.extend(append(&pool, "mixed", 4, DECISION).await);
    memory.segment_pending().await.unwrap();

    let formed = episodes(&pool, "mixed").await;
    assert_eq!(formed.len(), 2, "{formed:?}");
    assert_eq!(
        (formed[0].0, formed[0].1, formed[0].2),
        (0, 3, 0),
        "general questions are raw"
    );
    assert_eq!((formed[1].0, formed[1].1, formed[1].2), (4, 5, 2), "a decision is full");
    assert_eq!(formed[1].3, "topic_shift");

    // Only the decision is handed out.
    assert_eq!(memory.pending().await.unwrap(), 1);
    let task = memory.next_task("client").await.unwrap().expect("the decision");
    assert_eq!(task.turns.len(), 2);
    assert!(task.turns[0].text.contains("Heron"));
    memory.complete_task(&task.task_id, "client", &[], &[]).await.unwrap();
    assert!(memory.next_task("client").await.unwrap().is_none(), "raw turns wait");
    assert_eq!(memory.pending().await.unwrap(), 0);

    // Recalling one of the raw turns promotes its episode.
    assert_eq!(memory.promote(&ids[1..2]).await.unwrap(), 1);
    let task = memory.next_task("client").await.unwrap().expect("the promoted episode");
    assert_eq!(task.turns.len(), 4);
    assert!(task.turns[0].text.contains("retry loop"));
    memory.complete_task(&task.task_id, "client", &[], &[]).await.unwrap();
    assert_eq!(memory.promote(&ids[1..2]).await.unwrap(), 0, "nothing left to process");
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn turns_arriving_in_pieces_form_the_same_episodes(pool: PgPool) {
    let memory = Memory::new(pool.clone(), TENANT);
    let all: Vec<(AuthorRole, &str)> = RETRIES.iter().chain(DECISION).chain(RETRIES).copied().collect();
    append(&pool, "whole", 0, &all).await;
    memory.segment_pending().await.unwrap();
    for (i, turn) in all.iter().enumerate() {
        append(&pool, "pieces", i as i32, &[*turn]).await;
        memory.segment_pending().await.unwrap();
    }
    let whole = episodes(&pool, "whole").await;
    assert_eq!(whole.len(), 3, "{whole:?}");
    assert_eq!(whole, episodes(&pool, "pieces").await);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_client_can_report_a_topic_change_and_the_split_survives(pool: PgPool) {
    let memory = Memory::new(pool.clone(), TENANT);
    // Too few words in common or apart for the automatic signals to cut it.
    let ids = append(
        &pool,
        "terse",
        0,
        &[
            (U, "We decided Heron ships on Fridays."),
            (A, "Understood."),
            (U, "Also, I prefer tabs."),
            (A, "Understood."),
        ],
    )
    .await;
    let task = memory.next_task("client").await.unwrap().expect("one episode");
    assert_eq!(task.turns.len(), 4);
    let ev = |i: usize| format!("ev_{}", ids[i].simple());

    // A turn outside the task, the episode's own first turn and a made-up id change nothing.
    let other = append(&pool, "other", 0, DECISION).await;
    let result = memory
        .complete_task(
            &task.task_id,
            "client",
            &[],
            &[ev(2), ev(0), format!("ev_{}", other[0].simple()), "ev_nonsense".into()],
        )
        .await
        .unwrap();
    assert_eq!(result.topic_changes_accepted, 1);
    let formed = episodes(&pool, "terse").await;
    assert_eq!(formed.len(), 2, "{formed:?}");
    assert_eq!((formed[1].0, formed[1].1, formed[1].3.as_str()), (2, 3, "reported"));
    assert!(
        formed.iter().all(|e| e.4 == e.1),
        "both halves stay processed: {formed:?}"
    );

    // More turns arrive: the reported split is still there, and only the new turns are pending.
    append(&pool, "terse", 4, &[(U, "And we never deploy Heron on Mondays.")]).await;
    memory.segment_pending().await.unwrap();
    let formed = episodes(&pool, "terse").await;
    assert_eq!(formed[1].0, 2, "{formed:?}");
    assert_eq!(formed[1].3, "reported");
    let mut seen = Vec::new();
    while let Some(task) = memory.next_task("client").await.unwrap() {
        seen.extend(task.turns.iter().map(|t| t.text.clone()));
        memory.complete_task(&task.task_id, "client", &[], &[]).await.unwrap();
    }
    assert!(seen.iter().any(|t| t.contains("Mondays")));
    assert!(
        !seen.iter().any(|t| t.contains("Fridays") || t.contains("tabs")),
        "{seen:?}"
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn without_the_gate_everything_is_extracted(pool: PgPool) {
    let memory = Memory::new(pool.clone(), TENANT).with_formation(orbit_memory::Formation {
        gate: false,
        ..Default::default()
    });
    append(&pool, "chatter", 0, RETRIES).await;
    let task = memory.next_task("client").await.unwrap().expect("ungated");
    assert_eq!(task.turns.len(), 4);
}
