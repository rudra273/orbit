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

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn consolidation_links_only_what_a_client_states_validly(pool: PgPool) {
    let corpus = Corpus::generate(6, 30_000);
    let ids = orbitbench::load::load(&Ledger::new(pool.clone(), T), &corpus)
        .await
        .unwrap();
    let memory = Memory::new(pool.clone(), T);
    orbitbench::oracle::extract(&memory, &corpus, &ids).await.unwrap();

    let task = memory
        .next_consolidation("test")
        .await
        .unwrap()
        .expect("bridged beliefs to judge");
    assert_eq!(task.kind, "associate");
    assert!(task.pairs.len() >= 2, "{}", task.pairs.len());
    let handles = |i: usize| {
        (
            task.pairs[i][0].handle.clone().unwrap(),
            task.pairs[i][1].handle.clone().unwrap(),
        )
    };
    let (a0, b0) = handles(0);
    let (a1, b1) = handles(1);
    let mut judgments = vec![
        orbit_memory::Judgment {
            pair: 0,
            verdict: "related".into(),
            statement: Some(format!("{a0} and {b0} rest on the same technology.")),
        },
        orbit_memory::Judgment {
            pair: 1,
            verdict: "related".into(),
            statement: Some(format!("{a1} and {b1} both serve 300 users.")),
        },
    ];
    judgments.extend((2..task.pairs.len()).map(|i| orbit_memory::Judgment {
        pair: i,
        verdict: "unrelated".into(),
        statement: None,
    }));
    let outcomes = memory
        .complete_consolidation(&task.task_id, "test", &judgments)
        .await
        .unwrap();
    assert_eq!(outcomes[0].status, "accepted");
    assert_eq!(outcomes[1].status, "rejected", "a value typed by the client is refused");

    // Judged pairs are never asked again; a rejected judgement may be retried.
    let judged: Vec<String> = task
        .pairs
        .iter()
        .zip(&outcomes)
        .filter(|(_, o)| o.status == "accepted")
        .map(|(p, _)| format!("{}{}", p[0].id, p[1].id))
        .collect();
    if let Some(next) = memory.next_consolidation("test").await.unwrap() {
        assert!(
            next.pairs
                .iter()
                .all(|p| !judged.contains(&format!("{}{}", p[0].id, p[1].id)) || next.kind != task.kind)
        );
    }

    let graph = orbit_graph::GraphCache::new(pool.clone(), T)
        .get(&orbit_core::Access::Owner)
        .await
        .unwrap();
    let id = |s: &str| Uuid::parse_str(s.strip_prefix("bl_").unwrap()).unwrap();
    let a = graph.get(id(&task.pairs[0][0].id)).unwrap();
    let b = graph.get(id(&task.pairs[0][1].id)).unwrap();
    assert!(
        graph.edges[a as usize]
            .iter()
            .any(|e| e.to == b && e.kind == orbit_graph::EdgeKind::Associated)
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_why_question_gets_the_reason_for_the_decision_it_names(pool: PgPool) {
    let corpus = Corpus::generate(6, 30_000);
    let ids = orbitbench::load::load(&Ledger::new(pool.clone(), T), &corpus)
        .await
        .unwrap();
    orbitbench::oracle::extract(&Memory::new(pool.clone(), T), &corpus, &ids)
        .await
        .unwrap();
    let recall = Recall::new(pool.clone(), T, None);
    let reason = corpus.world.facts.iter().find(|f| f.slot == Slot::Reason).unwrap();
    let db = corpus.world.find(&reason.subject, Slot::Database).next().unwrap();
    let ask = |query: String| SearchRequest {
        query,
        limit: 5,
        include_tool_activity: false,
        as_of: None,
    };

    let why = recall
        .search(&ask(format!("Why did we choose {} for {}?", db.value, reason.subject)))
        .await
        .unwrap();
    assert_eq!(why.status, Verdict::Grounded);
    assert_eq!(why.beliefs[0].value, reason.value);
    assert_eq!(why.beliefs[0].scope.get("about").map(String::as_str), Some("database"));

    let rejected = corpus.world.find(&reason.subject, Slot::Rejected).next().unwrap();
    let out = recall
        .search(&ask(format!(
            "Which database options did we reject for {}?",
            reason.subject
        )))
        .await
        .unwrap();
    assert_eq!(out.beliefs[0].value, rejected.value);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn what_i_said_i_would_do_is_answered_from_intentions(pool: PgPool) {
    let memory = Memory::new(pool.clone(), T);
    memory
        .intend(&orbit_memory::IntendRequest {
            what: "upgrade sqlx before the release".into(),
            user_quote: "remind me to upgrade sqlx before the release".into(),
            project: Some("Heron".into()),
            entity: None,
            due: None,
            client: Some("test".into()),
        })
        .await
        .unwrap();
    let recall = Recall::new(pool.clone(), T, None);
    let out = recall
        .search(&SearchRequest {
            query: "What did I say I'd do for Heron?".into(),
            limit: 5,
            include_tool_activity: false,
            as_of: None,
        })
        .await
        .unwrap();
    assert_eq!(out.status, Verdict::Grounded);
    assert_eq!(out.beliefs[0].value, "upgrade sqlx before the release");
    assert_eq!(
        out.beliefs[0].basis, "reported",
        "relayed by a client, not heard first-hand"
    );
}
