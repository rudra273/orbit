//! The Echo Guard ([07 §4](../../../docs/architecture/07-consolidation.md)): Orbit's own output,
//! repeated back by an assistant, must not count as fresh support.
//!
//! Every belief served by recall or context is logged. An assistant-authored claim with the same
//! subject, predicate, object and scope as a belief served in the last [`WINDOW_HOURS`] hours is
//! marked `echo_of_belief` and left out of revision. A user's own words still count; an explicit
//! confirmation is a `ratify`, which counts by design. A narrowly attributed quotation is also checked against recent disclosures.

use crate::{Memory, MemoryError};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub const WINDOW_HOURS: i32 = 24;

impl Memory {
    /// Logs that these beliefs (`bl_…`) were served.
    pub async fn disclosed(&self, belief_ids: &[String]) -> Result<(), MemoryError> {
        let ids: Vec<Uuid> = belief_ids
            .iter()
            .filter_map(|b| b.strip_prefix("bl_").and_then(|s| Uuid::parse_str(s).ok()))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let mut tx = self.read().await?;
        sqlx::query(
            "insert into disclosure (tenant_id, belief_id) select $1, unnest($2::uuid[]) on conflict do nothing",
        )
        .bind(self.tenant_id)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// The served belief an assistant claim repeats, if any.
pub(crate) async fn echo_of(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    subject: Uuid,
    predicate: &str,
    object_entity: Option<Uuid>,
    object_literal: Option<Uuid>,
    scope: &serde_json::Value,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "select b.belief_id from disclosure d join belief b on b.tenant_id = d.tenant_id and b.belief_id = d.belief_id
         where d.tenant_id = $1 and d.served_at > now() - make_interval(hours => $7)
           and b.subject_id = $2 and b.predicate = $3 and b.scope = $6
           and b.object_entity_id is not distinct from $4 and b.object_literal_id is not distinct from $5
         order by d.served_at desc limit 1",
    )
    .bind(tenant)
    .bind(subject)
    .bind(predicate)
    .bind(object_entity)
    .bind(object_literal)
    .bind(scope)
    .bind(WINDOW_HOURS)
    .fetch_optional(&mut **tx)
    .await
}

/// Attribution alone cannot suppress a decision, correction or explicit endorsement.
pub(crate) fn attributed(text: &str, act: crate::Act) -> bool {
    let text = text.trim().to_lowercase();
    matches!(act, crate::Act::Assert | crate::Act::Report)
        && [
            "as you said, ",
            "you said: ",
            "you wrote: ",
            "quoting you: ",
            "as orbit said, ",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        && ![
            "i agree",
            "i confirm",
            "i prefer",
            "i chose",
            "let's",
            "instead",
            "but ",
            "actually ",
        ]
        .iter()
        .any(|cue| text.contains(cue))
}
#[test]
fn explicit_confirmation_is_not_an_echo() {
    use crate::Act;
    assert!(attributed("As you said, use Redis", Act::Report));
    assert!(!attributed("As you said, use Redis", Act::Ratify));
    assert!(!attributed("As you said, use Redis. I agree", Act::Assert));
    assert!(!attributed("Use Redis", Act::Assert));
}
