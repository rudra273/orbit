//! Recompute directly from visible user turns. No generated facts or stale summary cache.
use crate::{Memory, MemoryError, episode::CONVERSATION};
use chrono::{DateTime, Utc};
use std::collections::BTreeSet;
use uuid::Uuid;
type Extract = (Uuid, Uuid, DateTime<Utc>, Vec<u8>);

impl Memory {
    /// Summarize four recent project episodes, giving more space to relevant user statements.
    pub async fn episode_highlights(&self, project: Uuid) -> Result<Vec<String>, MemoryError> {
        let mut tx = self.read().await?;
        let rows: Vec<Extract> = sqlx::query_as(&format!(
            "with recent as (
              select p.episode_id,lower(p.span) as started from episode p
              join source s on s.tenant_id=p.tenant_id and s.source_id=p.source_id
              where p.tenant_id=$1 and p.project_id=$2 and s.project_id=$2 and p.level='episode'
              and exists(select 1 from evidence e where e.tenant_id=p.tenant_id and e.episode_id=p.episode_id
                  and e.author_role='user' and {CONVERSATION})
              order by started desc,p.episode_id limit 4)
            select r.episode_id,pick.evidence_id,pick.occurred_at,pick.content from recent r
            cross join lateral (
              select e.evidence_id,e.occurred_at,e.seq,substring(e.content from 1 for 2400) as content
              from evidence e left join turn_salience t using (tenant_id,evidence_id)
              where e.tenant_id=$1 and e.episode_id=r.episode_id and e.author_role='user' and {CONVERSATION}
              order by t.score desc nulls last,e.seq desc limit 8
            ) pick order by r.started desc,r.episode_id,pick.seq"
        ))
        .bind(self.tenant_id)
        .bind(project)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows.chunk_by(|a, b| a.0 == b.0).filter_map(summarize).collect())
    }
}

fn summarize(turns: &[Extract]) -> Option<String> {
    let mut candidates = vec![];
    let mut seen = BTreeSet::new();
    for (i, (_, id, at, bytes)) in turns.iter().enumerate().rev() {
        let text = String::from_utf8_lossy(bytes);
        for sentence in text.lines() {
            let line = sentence.trim();
            let norm = line.to_lowercase();
            if line.chars().count() < 8 || !seen.insert(norm.clone()) {
                continue;
            }
            let explicit = [
                "decided", "instead", "must ", "use ", "prefer ", "next ", "please ", "need ", "should ", "don't ",
                "avoid ",
            ]
            .iter()
            .any(|w| norm.contains(w));
            let score = 4 * usize::from(explicit) + 2 * usize::from(i + 1 == turns.len()) + usize::from(i == 0);
            let end = line.char_indices().nth(220).map(|(p, _)| p).unwrap_or(line.len());
            let suffix = if end < line.len() || bytes.len() == 2400 {
                "…"
            } else {
                ""
            };
            candidates.push((
                score,
                i,
                format!("{} · ev_{} · {}{}", at.date_naive(), id.simple(), &line[..end], suffix),
            ));
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
    let mut used = BTreeSet::new();
    candidates.retain(|c| used.insert(c.1));
    candidates.truncate(3);
    candidates.sort_by_key(|c| c.1);
    if candidates.is_empty() {
        return None;
    }
    Some(format!(
        "Episode summary · quoted user statements, oldest first\n{}",
        candidates.into_iter().map(|c| c.2).collect::<Vec<_>>().join("\n")
    ))
}

#[test]
fn deduplicates_preserves_corrections_and_handles_unicode() {
    let turn = |n, s: &str| (Uuid::nil(), Uuid::from_u128(n), Utc::now(), s.as_bytes().to_vec());
    let rows = [
        turn(1, "Use SQLite."),
        turn(2, "Use SQLite."),
        turn(3, "Use Postgres 18.1 instead."),
        turn(4, "ଓଡ଼ିଆ ଭାଷାରେ ଲେଖ।"),
    ];
    let text = summarize(&rows).unwrap();
    assert_eq!(text.matches("SQLite").count(), 1);
    assert!(text.find("SQLite").unwrap() < text.find("Postgres").unwrap());
    assert!(text.contains("ଓଡ଼ିଆ") && text.matches("ev_").count() == 3);
    assert!(text.contains("18.1 instead."));
    assert_eq!(summarize(&[]), None);
}
