//! The owner's review queue and belief inspection, for Orbit's own UI
//! ([07 §11](../../../docs/architecture/07-consolidation.md)).
//!
//! Review items are what only the owner can settle: disputes, corrections from weaker channels
//! than the belief they target, and inferences waiting for confirmation. Inspection walks one
//! belief down to the claims behind it and the exact turns they quote.

use crate::{BeliefItem, Memory, MemoryError, When};
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

/// One open item in the review queue.
#[derive(Clone, Debug, Serialize)]
pub struct ReviewItem {
    pub id: Uuid,
    /// dispute | weak_correction | inference
    pub reason: String,
    pub created_at: DateTime<Utc>,
    /// The claim it concerns (`cl_…`).
    pub claim_id: String,
    /// What the claim says, rendered from its handles.
    pub claim_text: String,
    /// The belief version it concerns, when one is believed now (`bl_…`).
    pub belief_id: Option<String>,
}

/// One claim behind a belief, with the words it rests on.
#[derive(Clone, Debug, Serialize)]
pub struct ClaimView {
    pub id: String,
    /// supports | attacks
    pub role: String,
    /// user | assistant | tool | system
    pub speaker: String,
    pub act: String,
    pub text: String,
    pub integrity: String,
    pub explicitness: String,
    pub at: DateTime<Utc>,
    pub retracted: bool,
    pub quotes: Vec<QuoteView>,
    /// For an inferred claim: how many of the user's claims it rests on.
    pub supports: usize,
}

/// A quoted span and the turn around it.
#[derive(Clone, Debug, Serialize)]
pub struct QuoteView {
    pub evidence_id: String,
    /// Who wrote the turn.
    pub author: String,
    pub via: Option<String>,
    pub conversation: Option<String>,
    pub at: DateTime<Utc>,
    pub before: String,
    pub quote: String,
    pub after: String,
}

/// A belief with its history and justification.
#[derive(Clone, Debug, Serialize)]
pub struct BeliefDetail {
    pub belief: BeliefItem,
    /// Every version of the same slot, oldest first, this one included.
    pub history: Vec<BeliefItem>,
    pub claims: Vec<ClaimView>,
    pub open_reviews: Vec<ReviewItem>,
}

/// Context shown on each side of a quote.
const CONTEXT_CHARS: usize = 240;

type ClaimRow = (
    Uuid,
    String,
    String,
    String,
    String,
    String,
    String,
    DateTime<Utc>,
    bool,
    i64,
);
type QuoteRow = (
    Uuid,
    String,
    Option<String>,
    Option<String>,
    DateTime<Utc>,
    Vec<u8>,
    i32,
    i32,
);

impl Memory {
    /// The open review items, oldest first.
    pub async fn reviews(&self, limit: i64) -> Result<Vec<ReviewItem>, MemoryError> {
        self.reviews_where(None, limit).await
    }

    async fn reviews_where(&self, belief: Option<Uuid>, limit: i64) -> Result<Vec<ReviewItem>, MemoryError> {
        let mut tx = self.read().await?;
        type Row = (Uuid, String, DateTime<Utc>, Uuid, String, Option<Uuid>);
        let rows: Vec<Row> = sqlx::query_as(
            "select r.review_id, r.reason, r.created_at, r.claim_id, c.statement_tpl,
                    (select b.belief_id from belief b where b.tenant_id = r.tenant_id and b.version_key = r.version_key
                       and upper_inf(b.believed) order by lower(b.believed) desc limit 1)
             from review_item r join claim c on c.tenant_id = r.tenant_id and c.claim_id = r.claim_id
             where r.tenant_id = $1 and r.resolved_at is null
               and ($2::uuid is null or exists (select 1 from belief b where b.tenant_id = r.tenant_id
                      and b.belief_id = $2 and (b.version_key = r.version_key
                        or exists (select 1 from justification j where j.tenant_id = b.tenant_id
                                     and j.belief_id = b.belief_id and j.claim_id = r.claim_id))))
             order by r.created_at limit $3",
        )
        .bind(self.tenant_id)
        .bind(belief)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        let mut out = Vec::new();
        for (id, reason, created_at, claim, tpl, belief) in rows {
            let (claim_text, _) = self.render(&mut tx, &tpl).await?;
            out.push(ReviewItem {
                id,
                reason,
                created_at,
                claim_id: format!("cl_{}", claim.simple()),
                claim_text,
                belief_id: belief.map(|b| format!("bl_{}", b.simple())),
            });
        }
        tx.commit().await?;
        Ok(out)
    }

    /// Marks a review item settled, with how. Only the owner settles reviews.
    pub async fn resolve_review(&self, id: Uuid, resolution: &str) -> Result<bool, MemoryError> {
        if !self.access.is_owner() {
            return Err(MemoryError::Invalid("only the owner settles reviews".into()));
        }
        let mut tx = self.begin().await?;
        let n = sqlx::query(
            "update review_item set resolved_at = now(), resolution = $3
             where tenant_id = $1 and review_id = $2 and resolved_at is null",
        )
        .bind(self.tenant_id)
        .bind(id)
        .bind(resolution)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(n > 0)
    }

    /// Settles every open review on a belief's slot after the owner acted on it.
    pub(crate) async fn settle_reviews(&self, belief: Uuid, resolution: &str) -> Result<(), MemoryError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "update review_item r set resolved_at = now(), resolution = $3
             from belief b, belief s
             where r.tenant_id = $1 and r.resolved_at is null and b.tenant_id = r.tenant_id and b.belief_id = $2
               and s.tenant_id = b.tenant_id and s.slot_key = b.slot_key and s.subject_id = b.subject_id
               and s.predicate = b.predicate
               and (s.version_key = r.version_key
                    or exists (select 1 from justification j where j.tenant_id = s.tenant_id
                                 and j.belief_id = s.belief_id and j.claim_id = r.claim_id))",
        )
        .bind(self.tenant_id)
        .bind(belief)
        .bind(resolution)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// One belief down to its claims and quotes, or `None` when there is no such belief.
    pub async fn belief_detail(&self, memory_id: &str) -> Result<Option<BeliefDetail>, MemoryError> {
        let Some(id) = memory_id.strip_prefix("bl_").and_then(|s| Uuid::parse_str(s).ok()) else {
            return Ok(None);
        };
        let Some(belief) = self.beliefs_by_id(&[id]).await?.into_iter().next() else {
            return Ok(None);
        };
        let history: Vec<BeliefItem> = self
            .beliefs(&[belief.subject_id], std::slice::from_ref(&belief.predicate), When::All)
            .await?
            .into_iter()
            .filter(|b| b.slot_key == belief.slot_key)
            .collect();

        let mut tx = self.read().await?;
        let rows: Vec<ClaimRow> = sqlx::query_as(
            "select c.claim_id, j.role, c.speaker_role, c.act, c.statement_tpl, c.integrity::text, c.explicitness,
                    c.asserted_at, c.retracted_at is not null,
                    (select count(*) from claim_support s where s.tenant_id = c.tenant_id and s.claim_id = c.claim_id)
             from justification j join claim c on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
             where j.tenant_id = $1 and j.belief_id = $2 and j.role in ('supports', 'attacks')
             order by c.asserted_at",
        )
        .bind(self.tenant_id)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        let mut claims = Vec::new();
        for (claim, role, speaker, act, tpl, integrity, explicitness, at, retracted, supports) in rows {
            let (text, _) = self.render(&mut tx, &tpl).await?;
            let quotes: Vec<QuoteRow> = sqlx::query_as(
                "select e.evidence_id, e.author_role, s.app, s.title, e.occurred_at, e.content, a.byte_start, a.byte_end
                 from claim_anchor a
                 join evidence e on e.tenant_id = a.tenant_id and e.evidence_id = a.evidence_id
                 join source s on s.tenant_id = e.tenant_id and s.source_id = e.source_id
                 where a.tenant_id = $1 and a.claim_id = $2 and e.content is not null and e.erased_at is null
                 order by e.occurred_at, a.byte_start",
            )
            .bind(self.tenant_id)
            .bind(claim)
            .fetch_all(&mut *tx)
            .await?;
            claims.push(ClaimView {
                id: format!("cl_{}", claim.simple()),
                role,
                speaker,
                act,
                text,
                integrity,
                explicitness,
                at,
                retracted,
                quotes: quotes.into_iter().filter_map(quote_view).collect(),
                supports: supports as usize,
            });
        }
        tx.commit().await?;
        let open_reviews = self.reviews_where(Some(id), 50).await?;
        Ok(Some(BeliefDetail {
            belief,
            history,
            claims,
            open_reviews,
        }))
    }
}

fn quote_view((id, author, via, conversation, at, content, start, end): QuoteRow) -> Option<QuoteView> {
    let text = String::from_utf8(content).ok()?;
    let (start, end) = (start as usize, end as usize);
    let quote = text.get(start..end)?.to_string();
    let before: String = text[..start]
        .chars()
        .rev()
        .take(CONTEXT_CHARS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let after: String = text[end..].chars().take(CONTEXT_CHARS).collect();
    Some(QuoteView {
        evidence_id: format!("ev_{}", id.simple()),
        author,
        via,
        conversation,
        at,
        before,
        quote,
        after,
    })
}
