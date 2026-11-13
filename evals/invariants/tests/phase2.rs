//! Spreading activation over the memory graph, on a generated corpus. Needs PostgreSQL.

use orbit_ledger::Ledger;
use orbit_memory::Memory;
use orbit_recall::{Recall, SearchRequest, Verdict};
use orbitbench::{Corpus, world::Slot};
use sqlx::PgPool;
use uuid::Uuid;

const T: Uuid = Uuid::from_u128(0x2a);

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn an_evolution_question_brings_the_replaced_version_along(pool: PgPool) {
    let corpus = Corpus::generate(6, 30_000);
    let ids = orbitbench::load::load(&Ledger::new(pool.clone(), T), &corpus)
        .await
        .unwrap();
    orbitbench::oracle::extract(&Memory::new(pool.clone(), T), &corpus, &ids)
        .await
        .unwrap();
    let raw = orbit_index::RawIndexer::new(pool.clone(), T);
    while raw.run_once(1_000).await.unwrap() > 0 {}

    let changed = corpus
        .world
        .facts
        .iter()
        .find(|f| f.slot == Slot::Database && f.replaced_by.is_some() && !f.corrected)
        .expect("a database that changed");
    let now = &corpus.world.facts[changed.replaced_by.unwrap()];
    let recall = Recall::new(pool.clone(), T, None);
    let result = recall
        .search(&SearchRequest {
            query: format!("How did {}'s database change over time?", changed.subject),
            limit: 5,
            include_tool_activity: false,
            as_of: None,
        })
        .await
        .unwrap();
    assert_eq!(result.status, Verdict::Grounded);
    assert_eq!(result.intent, orbit_graph::Intent::Evolution);
    assert_eq!(result.beliefs[0].value, now.value);
    let related: Vec<&str> = result
        .related
        .iter()
        .filter_map(|r| r.belief.as_ref())
        .map(|b| b.value.as_str())
        .collect();
    assert!(
        related.contains(&changed.value.as_str()),
        "the earlier version is connected: {related:?}"
    );
}
