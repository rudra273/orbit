//! Prospective memory: what the user said they would do, and when to bring it up.
//!
//! An intention is an ordinary `intends` belief about the owner, in the user's own words, plus a
//! trigger: a due time, and/or a project or entity whose coming up makes it relevant. Intentions
//! come from `orbit_intend`, or from extraction when a client proposes an `intends` claim. A due
//! one is shown in `orbit_context`; it stays open until a client reports it done or cancelled.

use crate::{
    Memory, MemoryError,
    entity::{EntityRef, SELF_TYPE},
    proposal::{Act, ClaimProposal, Object, QuoteRef, Speaker},
};
use chrono::{DateTime, Utc};
use orbit_core::{AuthorRole, Integrity};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Most intentions shown in one context.
const SHOWN: i64 = 5;

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
pub struct IntendRequest {
    /// What the user will do, exactly as they said it (it must appear in `user_quote`).
    pub what: String,
    /// The user's own words, verbatim.
    pub user_quote: String,
    /// Bring it up when working on this project.
    #[serde(default)]
    pub project: Option<String>,
    /// Bring it up when this person, service or technology comes up.
    #[serde(default)]
    pub entity: Option<String>,
    /// Bring it up from this time (RFC 3339).
    #[serde(default)]
    pub due: Option<DateTime<Utc>>,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct IntentionItem {
    pub id: String,
    /// The user's words for it.
    pub what: String,
    pub project: Option<String>,
    pub entity: Option<String>,
    pub due: Option<DateTime<Utc>>,
    pub said_at: DateTime<Utc>,
    /// open | done | cancelled
    pub status: String,
    /// Why it is shown now: due | project | entity | standing.
    pub reason: Option<String>,
    #[serde(skip)]
    pub claim_id: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntentionStatus {
    Done,
    Cancelled,
}

impl Memory {
    pub async fn intend(&self, request: &IntendRequest) -> Result<IntentionItem, MemoryError> {
        if !request.user_quote.contains(request.what.trim()) || request.what.trim().is_empty() {
            return Err(MemoryError::Invalid(
                "`what` must be the user's words, copied from user_quote".into(),
            ));
        }
        let client = request.client.as_deref().unwrap_or("mcp-client");
        let key = format!(
            "intend:{client}:{}",
            orbit_core::sha256(request.user_quote.as_bytes())
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let project = self
            .write_target(None, &request.project.iter().cloned().collect::<Vec<_>>())
            .await?;
        let (evidence, _) = self
            .write_evidence(
                client,
                AuthorRole::User,
                Integrity::UserRelayed,
                &request.user_quote,
                &key,
                project,
            )
            .await?;
        let mut scope = std::collections::BTreeMap::new();
        if let Some(p) = request.project.as_deref().filter(|p| !p.trim().is_empty()) {
            scope.insert("project".to_string(), p.trim().to_string());
        }
        let proposal = ClaimProposal {
            speaker: Speaker::User,
            act: Act::Plan,
            subject: EntityRef {
                name: "owner".into(),
                kind: SELF_TYPE.into(),
            },
            predicate: "intends".into(),
            object: Object::Value(request.what.trim().to_string()),
            negated: false,
            scope,
            quotes: vec![QuoteRef {
                evidence_id: format!("ev_{}", evidence.simple()),
                text: request.user_quote.clone(),
            }],
            referenced: vec![],
        };
        let outcome = self
            .submit(client, &[evidence], &[proposal])
            .await?
            .pop()
            .expect("one outcome");
        let claim = outcome
            .claim_id
            .as_deref()
            .and_then(|c| c.strip_prefix("cl_"))
            .and_then(|c| Uuid::parse_str(c).ok())
            .ok_or_else(|| {
                MemoryError::Invalid(
                    outcome
                        .reason
                        .clone()
                        .unwrap_or_else(|| "the intention was not accepted".into()),
                )
            })?;
        let trigger = serde_json::json!({ "due": request.due, "project": request.project, "entity": request.entity });
        let mut tx = self.begin().await?;
        sqlx::query("update intention set trigger = $3 where tenant_id = $1 and claim_id = $2")
            .bind(self.tenant_id)
            .bind(claim)
            .bind(&trigger)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let items = self.intentions(None, &[], true).await?;
        items
            .into_iter()
            .find(|i| i.claim_id == claim)
            .ok_or_else(|| MemoryError::Invalid("the intention was not stored".into()))
    }

    /// Open intentions relevant now: due ones, ones about `project` or an entity in `mentioned`,
    /// and ones with no trigger. With `all`, every open intention. Surfacing is counted.
    pub async fn intentions(
        &self,
        project: Option<&str>,
        mentioned: &[String],
        all: bool,
    ) -> Result<Vec<IntentionItem>, MemoryError> {
        let mut tx = self.read().await?;
        type Row = (Uuid, serde_json::Value, String, DateTime<Utc>, Option<String>, Uuid);
        let rows: Vec<Row> = sqlx::query_as(
            "select i.intention_id, i.trigger, i.status, c.asserted_at, l.exact, i.claim_id from intention i
             join claim c on c.tenant_id = i.tenant_id and c.claim_id = i.claim_id
             left join literal l on l.tenant_id = c.tenant_id and l.literal_id = c.object_literal_id
             where i.tenant_id = $1 and i.status = 'open' and c.retracted_at is null
             order by c.asserted_at",
        )
        .bind(self.tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        let now = Utc::now();
        let mut out = Vec::new();
        for (id, trigger, status, said_at, what, claim_id) in rows {
            let due: Option<DateTime<Utc>> = trigger.get("due").and_then(|d| serde_json::from_value(d.clone()).ok());
            let text = |k: &str| trigger.get(k).and_then(|v| v.as_str()).map(String::from);
            let (t_project, t_entity) = (text("project"), text("entity"));
            let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
            let reason = if due.is_some_and(|d| d <= now) {
                Some("due")
            } else if t_project.as_deref().zip(project).is_some_and(|(a, b)| same(a, b)) {
                Some("project")
            } else if t_entity
                .as_deref()
                .is_some_and(|e| mentioned.iter().any(|m| same(m, e)))
            {
                Some("entity")
            } else if due.is_none() && t_project.is_none() && t_entity.is_none() {
                Some("standing")
            } else {
                None
            };
            if reason.is_none() && !all {
                continue;
            }
            out.push(IntentionItem {
                id: format!("in_{}", id.simple()),
                what: what.unwrap_or_default(),
                project: t_project,
                entity: t_entity,
                due,
                said_at,
                status,
                reason: reason.map(String::from),
                claim_id,
            });
        }
        if !all {
            out.truncate(SHOWN as usize);
            let shown: Vec<Uuid> = out.iter().filter_map(|i| parse(&i.id)).collect();
            sqlx::query(
                "update intention set surfaced_count = surfaced_count + 1, last_surfaced_at = now()
                 where tenant_id = $1 and intention_id = any($2)",
            )
            .bind(self.tenant_id)
            .bind(&shown)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(out)
    }

    /// Marks an intention done or cancelled. Its belief and history stay.
    pub async fn close_intention(&self, id: &str, status: IntentionStatus) -> Result<(), MemoryError> {
        let intention = parse(id).ok_or_else(|| MemoryError::Invalid(format!("{id} is not an intention id (in_…)")))?;
        let mut tx = self.begin().await?;
        let changed = sqlx::query(
            "update intention set status = $3, closed_at = now()
             where tenant_id = $1 and intention_id = $2 and status = 'open' and orbit_claim_admitted(tenant_id, claim_id)",
        )
        .bind(self.tenant_id)
        .bind(intention)
        .bind(match status {
            IntentionStatus::Done => "done",
            IntentionStatus::Cancelled => "cancelled",
        })
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        if changed == 0 {
            return Err(MemoryError::Invalid(format!("no open intention {id}")));
        }
        Ok(())
    }
}

fn parse(id: &str) -> Option<Uuid> {
    id.strip_prefix("in_").and_then(|s| Uuid::parse_str(s).ok())
}

/// Called for every accepted claim: an `intends` claim by the user opens an intention, with the
/// claim's project scope as its trigger.
pub(crate) async fn opened(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    claim: Uuid,
    predicate: &str,
    speaker: AuthorRole,
    scope: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    if predicate != "intends" || speaker != AuthorRole::User {
        return Ok(());
    }
    let trigger = serde_json::json!({ "project": scope.get("project") });
    sqlx::query("insert into intention (tenant_id, claim_id, trigger) values ($1, $2, $3) on conflict do nothing")
        .bind(tenant)
        .bind(claim)
        .bind(trigger)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
