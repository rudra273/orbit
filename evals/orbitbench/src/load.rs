//! Loading a corpus into a brain through the same admission and ledger path as real imports.

use crate::{Corpus, render::Speaker};
use chrono::{DateTime, Duration, TimeZone, Utc};
use orbit_core::{AuthorRole, Integrity, Sensitivity};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use std::collections::HashMap;
use uuid::Uuid;

/// Day 1 of every world.
pub fn day_zero() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 9, 0, 0).single().expect("valid date")
}

/// Appends every session and returns the evidence id of each turn key.
pub async fn load(ledger: &Ledger, corpus: &Corpus) -> anyhow::Result<HashMap<String, Uuid>> {
    let mut ids = HashMap::new();
    for session in &corpus.sessions {
        // A session made only of files is a repository file, as `orbit import artifact` stores it.
        let file = session.turns.iter().all(|t| t.speaker == Speaker::Tool);
        let source = ledger
            .upsert_source(&SourceSpec {
                kind: if file { "repo_file" } else { "conversation" }.into(),
                external_ref: session.id.clone(),
                app: Some(session.client.clone()),
                model: None,
                title: Some(session.title.clone()),
                meta: Default::default(),
            })
            .await?;
        let start = day_zero() + Duration::days(i64::from(session.day) - 1);
        let events = session
            .turns
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (author_role, integrity, author_ref) = match t.speaker {
                    Speaker::User => (AuthorRole::User, Integrity::UserDirect, None),
                    Speaker::Assistant => (AuthorRole::Assistant, Integrity::Agent, None),
                    Speaker::Tool => (AuthorRole::Tool, Integrity::UserArtifact, Some("file".to_string())),
                };
                admit(IncomingEvent {
                    seq: i as i32,
                    author_role,
                    author_ref,
                    occurred_at: start + Duration::minutes(i as i64),
                    content: t.text.clone(),
                    idempotency_key: t.key.clone(),
                    integrity,
                    sensitivity: Sensitivity::Work,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let appended = ledger.append_batch(source, &events).await?;
        for (turn, a) in session.turns.iter().zip(appended) {
            ids.insert(turn.key.clone(), a.evidence_id.0);
        }
    }
    Ok(ids)
}
