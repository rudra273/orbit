//! An inferred belief answers in recall with its label but never grounds the answer until the
//! user confirms it. Needs PostgreSQL.

use chrono::{Duration, TimeZone, Utc};
use orbit_core::{AuthorRole, Integrity, Sensitivity};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use orbit_memory::{
    Act, ClaimProposal, CorrectAction, CorrectRequest, EntityRef, Judgment, Memory, Object, QuoteRef, Speaker,
};
use orbit_recall::{Recall, SearchRequest, Verdict};
use sqlx::PgPool;
use uuid::Uuid;

const TENANT: Uuid = Uuid::from_u128(0x1f3);

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn an_unconfirmed_inference_is_partial_until_the_user_confirms_it(pool: PgPool) {
    let ledger = Ledger::new(pool.clone(), TENANT);
    let memory = Memory::new(pool.clone(), TENANT);
    for (i, name) in ["Heron", "Quill", "Wren"].into_iter().enumerate() {
        let source = ledger
            .upsert_source(&SourceSpec {
                kind: "conversation".into(),
                external_ref: name.into(),
                app: Some("test".into()),
                model: None,
                title: None,
                meta: Default::default(),
            })
            .await
            .unwrap();
        let text = format!("{name} will keep its data in PostgreSQL as the database.");
        let at = Utc.with_ymd_and_hms(2026, 5, 1, 9, 0, 0).unwrap() + Duration::days(i as i64);
        let ev = ledger
            .append_batch(
                source,
                &[admit(IncomingEvent {
                    seq: 0,
                    author_role: AuthorRole::User,
                    author_ref: None,
                    occurred_at: at,
                    content: text.clone(),
                    idempotency_key: format!("{name}:0"),
                    integrity: Integrity::UserDirect,
                    sensitivity: Sensitivity::Work,
                })
                .unwrap()],
            )
            .await
            .unwrap()[0]
            .evidence_id
            .0;
        let out = memory
            .submit(
                "test",
                &[ev],
                &[ClaimProposal {
                    speaker: Speaker::User,
                    act: Act::Decide,
                    subject: EntityRef {
                        name: name.into(),
                        kind: "project".into(),
                    },
                    predicate: "database".into(),
                    object: Object::Entity(EntityRef {
                        name: "PostgreSQL".into(),
                        kind: "technology".into(),
                    }),
                    negated: false,
                    scope: Default::default(),
                    quotes: vec![QuoteRef {
                        evidence_id: format!("ev_{}", ev.simple()),
                        text,
                    }],
                    referenced: vec![],
                }],
            )
            .await
            .unwrap();
        assert_eq!(out[0].status, "accepted");
    }
    loop {
        let task = memory
            .next_consolidation("test")
            .await
            .unwrap()
            .expect("an induce task");
        let induce = task.kind == "induce";
        let verdict = match task.kind.as_str() {
            "induce" => "pattern",
            "associate" => "unrelated",
            _ => "different",
        };
        let n = task.pairs.len().max(task.patterns.len());
        let judgments: Vec<Judgment> = (0..n)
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
        if induce {
            break;
        }
    }

    let recall = Recall::new(pool.clone(), TENANT, None);
    let ask = || async {
        recall
            .search(&SearchRequest {
                query: "Which database do I tend to choose?".into(),
                limit: 5,
                include_tool_activity: false,
                as_of: None,
            })
            .await
            .unwrap()
    };
    let r = ask().await;
    assert_eq!(r.status, Verdict::Partial, "{:?}", r.gaps);
    assert_eq!(r.beliefs[0].value, "PostgreSQL");
    assert_eq!(r.beliefs[0].basis, "inferred");
    assert!(r.gaps.iter().any(|g| g.contains("not confirmed")), "{:?}", r.gaps);

    // The user says yes through an AI client: relayed words, so `reported` — and servable.
    let confirmed = memory
        .correct(&CorrectRequest {
            memory_id: r.beliefs[0].id.clone(),
            action: CorrectAction::Confirm,
            replacement: None,
            user_quote: "Yes, PostgreSQL is my usual pick.".into(),
            client: Some("test".into()),
        })
        .await
        .unwrap();
    assert_eq!(confirmed.status, "applied", "{}", confirmed.note);
    let r = ask().await;
    assert_eq!(r.status, Verdict::Grounded);
    assert_eq!(r.beliefs[0].basis, "reported");
}
