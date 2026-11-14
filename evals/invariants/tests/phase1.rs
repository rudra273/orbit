//! INV-4, 5, 6, 8 and 9 on a generated corpus with oracle extraction. Needs PostgreSQL.
//!
//! - **INV-4, history:** every version that ever held is returned as of a time inside it.
//! - **INV-5, basis ratchet:** no belief is `stated` unless a user-channel claim supports it.
//! - **INV-6, integrity floors:** a procedure never rests on an assistant's or agent's word.
//! - **INV-8, erasure:** after evidence is erased, no belief rests on it and no output quotes it.
//! - **INV-9, order independence:** loading the same conversations in another order gives the same beliefs.

use invariants::belief_state;
use orbit_ledger::Ledger;
use orbit_memory::{ClaimFields, EntityRef, Memory, Object, RememberRequest, SaidBy, When};
use orbitbench::Corpus;
use sqlx::PgPool;
use uuid::Uuid;

const A: Uuid = Uuid::from_u128(0x1a);
const B: Uuid = Uuid::from_u128(0x1b);

async fn brain(pool: &PgPool, tenant: Uuid, corpus: &Corpus) -> Memory {
    let ids = orbitbench::load::load(&Ledger::new(pool.clone(), tenant), corpus)
        .await
        .unwrap();
    let memory = Memory::new(pool.clone(), tenant);
    let report = orbitbench::oracle::extract(&memory, corpus, &ids).await.unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    memory
}

async fn all_subjects(pool: &PgPool, tenant: Uuid) -> Vec<Uuid> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query_scalar("select entity_id from entity")
        .fetch_all(&mut *tx)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv4_every_version_is_answerable_as_of_its_time(pool: PgPool) {
    let memory = brain(&pool, A, &Corpus::generate(6, 40_000)).await;
    let subjects = all_subjects(&pool, A).await;
    let history = memory.beliefs(&subjects, &[], When::All).await.unwrap();
    let held: Vec<_> = history
        .iter()
        .filter(|b| matches!(b.lifecycle.as_str(), "current" | "superseded"))
        .collect();
    assert!(
        held.iter().any(|b| b.lifecycle == "superseded"),
        "the corpus has changes"
    );
    for b in held {
        let at = b.valid_from + chrono::Duration::seconds(1);
        let then = memory
            .beliefs(&[b.subject_id], std::slice::from_ref(&b.predicate), When::AsOf(at))
            .await
            .unwrap();
        assert!(
            then.iter().any(|t| t.value == b.value && t.scope == b.scope),
            "{} {} as of {at}",
            b.subject,
            b.predicate
        );
    }
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv5_and_inv6_basis_and_floors_follow_the_channel(pool: PgPool) {
    let memory = brain(&pool, A, &Corpus::generate(6, 20_000)).await;
    // An assistant asserting a procedure, and a fact, through the write tool.
    for (predicate, value, text) in [
        ("deploy_command", "make ship", "Heron ships with `make ship`."),
        ("rate_limit", "999", "Heron's API allows 999 requests per minute."),
    ] {
        let result = memory
            .remember(&RememberRequest {
                content: text.into(),
                user_quote: None,
                said_by: SaidBy::Assistant,
                claim: Some(ClaimFields {
                    subject: EntityRef {
                        name: "Heron".into(),
                        kind: "project".into(),
                    },
                    predicate: predicate.into(),
                    object: Object::Value(value.into()),
                    scope: if predicate == "deploy_command" {
                        [("environment".to_string(), "production".to_string())].into()
                    } else {
                        Default::default()
                    },
                    act: None,
                }),
                client: Some("test".into()),
                idempotency_key: None,
                project: None,
            })
            .await
            .unwrap();
        assert_eq!(
            result.claim.unwrap().status,
            "accepted",
            "the claim is recorded either way"
        );
    }

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(A.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    // INV-5: a stated belief has a supporting claim from the user's own channel.
    let ungrounded: i64 = sqlx::query_scalar(
        "select count(*) from belief b where upper_inf(b.believed) and b.basis = 'stated' and not exists (
           select 1 from justification j join claim c using (tenant_id, claim_id)
           where j.tenant_id = b.tenant_id and j.belief_id = b.belief_id and j.role = 'supports'
             and c.speaker_role = 'user' and c.integrity >= 'user_relayed')",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(ungrounded, 0);
    // INV-6: no procedure rests on agent or external evidence.
    let below_floor: i64 = sqlx::query_scalar(
        "select count(*) from belief b join justification j using (tenant_id, belief_id) join claim c using (tenant_id, claim_id)
         where upper_inf(b.believed) and b.predicate = 'deploy_command' and j.role = 'supports' and c.integrity < 'user_relayed'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(below_floor, 0);
    let assistant_value: i64 = sqlx::query_scalar(
        "select count(*) from belief b join literal l on l.tenant_id = b.tenant_id and l.literal_id = b.object_literal_id
         where upper_inf(b.believed) and l.exact = '999' and b.basis = 'stated'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        assistant_value, 0,
        "an assistant's word never becomes the user's statement"
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv8_erased_evidence_leaves_no_belief_or_quote(pool: PgPool) {
    let corpus = Corpus::generate(6, 20_000);
    let memory = brain(&pool, A, &corpus).await;
    let subjects = all_subjects(&pool, A).await;
    let before = memory.beliefs(&subjects, &[], When::Now).await.unwrap();
    let victim = before
        .iter()
        .find(|b| b.sources.len() == 1)
        .expect("a belief with one source");
    let evidence = Uuid::parse_str(victim.sources[0].evidence_id.strip_prefix("ev_").unwrap()).unwrap();
    let quote = victim.sources[0].quote.clone();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(A.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("update evidence set erased_at = now(), content = null where evidence_id = $1")
        .bind(evidence)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(memory.settle().await.unwrap() > 0);

    let after = memory.beliefs(&subjects, &[], When::All).await.unwrap();
    assert!(!after.iter().any(|b| b.id == victim.id && b.lifecycle == "current"));
    assert!(
        !after.iter().flat_map(|b| &b.sources).any(|s| s.quote == quote),
        "no output quotes erased words"
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv9_ingestion_order_does_not_change_beliefs(pool: PgPool) {
    let corpus = Corpus::generate(8, 30_000);
    let mut reversed = corpus.clone();
    reversed.sessions.reverse();
    brain(&pool, A, &corpus).await;
    brain(&pool, B, &reversed).await;
    let a = belief_state(&pool, A).await.unwrap();
    let b = belief_state(&pool, B).await.unwrap();
    assert!(a.len() > 50);
    assert_eq!(a, b);
}

/// Segmentation and salience against the rest of the system: a raw-tier turn that recall
/// returns is promoted, and stored embeddings are readable as a boundary signal.
#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_recalled_raw_turn_earns_extraction(pool: PgPool) {
    use orbit_embed::{Embedder, Space, testing::WordHash};
    use orbit_index::{DenseIndexer, RawIndexer};
    use orbit_recall::{Recall, SearchRequest};
    use std::sync::Arc;

    let corpus = Corpus::generate(11, 20_000);
    orbitbench::load::load(&Ledger::new(pool.clone(), A), &corpus)
        .await
        .unwrap();
    let raw = RawIndexer::new(pool.clone(), A);
    while raw.run_once(1_000).await.unwrap() > 0 {}
    let embedder: Arc<dyn Embedder> = Arc::new(WordHash);
    let dense = DenseIndexer::new(pool.clone(), A, Space::hosted("test/word-hash", 64), embedder.clone());
    dense.register().await.unwrap();
    while dense.run_once(500).await.unwrap() > 0 {}

    // Episodes form with embeddings in place (the vectors are read back as a boundary signal).
    let memory = Memory::new(pool.clone(), A);
    memory.segment_pending().await.unwrap();
    let promoted = |pool: PgPool| async move {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("select set_config('orbit.tenant_id', $1, true)")
            .bind(A.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("select count(*) from episode where promoted_at is not null and tier = 2")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        n
    };
    assert_eq!(promoted(pool.clone()).await, 0);

    // A question no belief answers, whose words are in a filler exchange.
    let recall = Recall::new(pool.clone(), A, Some(embedder));
    let result = recall
        .search(&SearchRequest {
            query: "exponential backoff jitter retry loop".into(),
            limit: 5,
            include_tool_activity: false,
            as_of: None,
        })
        .await
        .unwrap();
    assert_eq!(result.status, orbit_recall::Verdict::Partial);
    assert!(
        promoted(pool.clone()).await > 0,
        "the episodes of recalled turns were promoted"
    );
}
