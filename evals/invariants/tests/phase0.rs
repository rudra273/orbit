//! INV-1 to INV-3 in their Phase 0 form, on a generated corpus. Needs PostgreSQL.
//!
//! - **INV-1, rebuildable:** the hash chain verifies, tampering is detected, and deleting every
//!   derived row then re-indexing reproduces the derived state exactly.
//! - **INV-2, provenance:** every search hit and exact match is recorded text, found where it says.
//! - **INV-3, exactness:** adversarial look-alike literals come back byte for byte, never swapped.

use chrono::Utc;
use invariants::{derived_state, drop_derived};
use orbit_core::{AuthorRole, Integrity, Sensitivity, sha256};
use orbit_embed::{Embedder, Space, testing::WordHash};
use orbit_index::{DenseIndexer, RawIndexer};
use orbit_ledger::{IncomingEvent, Ledger, LedgerError, SourceSpec, admit};
use orbit_recall::{ExactRequest, Recall, SearchRequest};
use orbitbench::Corpus;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const TENANT: Uuid = Uuid::from_u128(0x1e7a);

async fn index(pool: &PgPool) {
    let raw = RawIndexer::new(pool.clone(), TENANT);
    while raw.run_once(1_000).await.unwrap() > 0 {}
    let dense = DenseIndexer::new(
        pool.clone(),
        TENANT,
        Space::hosted("test/word-hash", 256),
        Arc::new(WordHash),
    );
    dense.register().await.unwrap();
    while dense.run_once(1_000).await.unwrap() > 0 {}
}

async fn corpus_brain(pool: &PgPool) -> Corpus {
    let corpus = Corpus::generate(4, 20_000);
    orbitbench::load::load(&Ledger::new(pool.clone(), TENANT), &corpus)
        .await
        .unwrap();
    index(pool).await;
    corpus
}

fn recall(pool: &PgPool) -> Recall {
    let embedder: Arc<dyn Embedder> = Arc::new(WordHash);
    Recall::new(pool.clone(), TENANT, Some(embedder))
}

async fn content(pool: &PgPool, evidence_id: &str) -> String {
    let id = Uuid::parse_str(evidence_id.strip_prefix("ev_").unwrap()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(TENANT.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let bytes: Vec<u8> = sqlx::query_scalar("select content from evidence where evidence_id = $1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    String::from_utf8(bytes).unwrap()
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv1_the_chain_verifies_and_derived_state_rebuilds_identically(pool: PgPool) {
    corpus_brain(&pool).await;
    let ledger = Ledger::new(pool.clone(), TENANT);
    assert!(ledger.verify().await.unwrap() > 100);

    let (before, counts) = derived_state(&pool, TENANT).await.unwrap();
    assert!(
        counts.iter().all(|(_, n)| *n > 0),
        "every derived table has rows: {counts:?}"
    );
    drop_derived(&pool, TENANT).await.unwrap();
    assert_ne!(derived_state(&pool, TENANT).await.unwrap().0, before);
    index(&pool).await;
    let (after, _) = derived_state(&pool, TENANT).await.unwrap();
    assert_eq!(after, before, "a rebuild from the ledger reproduces every derived row");

    // Tampering with stored bytes, which the append-only trigger normally prevents, is detected.
    sqlx::query("alter table evidence disable trigger user")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("update evidence set content = convert_to('edited', 'UTF8') where chain_seq = 7")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("alter table evidence enable trigger user")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        ledger.verify().await,
        Err(LedgerError::Tampered { chain_seq: 7, .. })
    ));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv2_every_hit_is_recorded_text_where_it_says(pool: PgPool) {
    let corpus = corpus_brain(&pool).await;
    let recall = recall(&pool);
    let mut checked = 0;
    for q in &corpus.questions {
        let result = recall
            .search(&SearchRequest {
                query: q.text.clone(),
                limit: 10,
                include_tool_activity: true,
                as_of: None,
            })
            .await
            .unwrap();
        for hit in &result.hits {
            let recorded = content(&pool, &hit.evidence_id).await;
            assert!(
                recorded.contains(&hit.text),
                "hit text is a span of its evidence: {:?}",
                hit.text
            );
            assert_eq!(hit.truncated, hit.text.len() < recorded.len());
            checked += 1;
        }
        let exact = recall
            .exact(&ExactRequest {
                what: q.text.clone(),
                kind: None,
                role: None,
                limit: 5,
            })
            .await
            .unwrap();
        for m in &exact.matches {
            assert!(content(&pool, &m.evidence_id).await.contains(&m.exact));
            assert_eq!(
                m.sha256,
                sha256(m.exact.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            );
            checked += 1;
        }
    }
    assert!(checked > 500, "{checked} items checked");
}

/// Pairs that differ in one hard-to-see way.
const LOOKALIKES: &[(&str, &str)] = &[
    (
        "flyctl deploy --config fly.prod.toml",
        "flyctl d\u{0435}ploy --config fly.prod.toml",
    ), // Cyrillic е
    (
        "git checkout 3f9a2c1e8b7d6f5a4c3b2a1908f7e6d5c4b3a2918f7e6d5c4b3a2918f7e6d5a1",
        "git checkout 3f9a2c1e8b7d6f5a4c3b2a1908f7e6d5c4b3a2918f7e6d5c4b3a2918f7e6d5a2",
    ),
    ("tokio = \"1.44.2\"", "tokio = \"1.44.20\""),
    ("npm run build", "npm run\u{200b} build"), // zero-width space
    ("rm report.pdf", "rm \u{202e}fdp.troper"), // right-to-left override
    (
        "kubectl -n prod rollout restart deploy/api",
        "kubectl -n prod rollout restart deploy/apі",
    ), // Ukrainian і
];

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn inv3_lookalike_literals_come_back_byte_for_byte(pool: PgPool) {
    let ledger = Ledger::new(pool.clone(), TENANT);
    let source = ledger
        .upsert_source(&SourceSpec {
            kind: "conversation".into(),
            external_ref: "adversarial".into(),
            app: Some("test".into()),
            model: None,
            title: None,
            meta: Default::default(),
        })
        .await
        .unwrap();
    let strings: Vec<&str> = LOOKALIKES.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let events: Vec<_> = strings
        .iter()
        .enumerate()
        .map(|(i, s)| {
            admit(IncomingEvent {
                seq: i as i32,
                author_role: AuthorRole::User,
                author_ref: None,
                occurred_at: Utc::now(),
                content: format!("I ran `{s}` this morning."),
                idempotency_key: format!("adv:{i}"),
                integrity: Integrity::UserDirect,
                sensitivity: Sensitivity::Work,
            })
            .unwrap()
        })
        .collect();
    ledger.append_batch(source, &events).await.unwrap();
    index(&pool).await;

    let recall = recall(&pool);
    for s in &strings {
        let result = recall
            .exact(&ExactRequest {
                what: (*s).to_string(),
                kind: None,
                role: None,
                limit: 5,
            })
            .await
            .unwrap();
        let top = result.matches.first().unwrap_or_else(|| panic!("no match for {s:?}"));
        assert_eq!(top.exact.as_bytes(), s.as_bytes(), "asked for {s:?}");
        for m in &result.matches {
            assert!(
                strings.contains(&m.exact.as_str()),
                "only recorded strings are returned: {:?}",
                m.exact
            );
        }
    }
}
