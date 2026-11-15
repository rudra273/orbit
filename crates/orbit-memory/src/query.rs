//! Reading beliefs: by subject and predicate, at a point in time, with the quotes behind them.
//!
//! Every item carries its basis, standing, lifecycle and validity, and the exact words it rests
//! on ([10 §3.2](../../../docs/architecture/10-interop-mcp-apis.md)). Statements are rendered from
//! their handles: entity names and literal bytes are filled in by Orbit, never by a model.

use crate::{Memory, MemoryError, revise::scope_of};
use chrono::{DateTime, Utc};
use orbit_formation::{HandleKind, render};
use serde::Serialize;
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Which version of a slot to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// What holds now.
    Now,
    /// What held at this moment, as now believed.
    AsOf(DateTime<Utc>),
    /// The first value the slot ever had (corrected mistakes excluded: they never held).
    First,
    /// Every version, oldest first: the slot's history.
    All,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct Source {
    pub evidence_id: String,
    pub at: DateTime<Utc>,
    /// The client it came through.
    pub via: Option<String>,
    /// Who wrote the words: user | assistant | tool (a file).
    pub role: String,
    /// The exact words.
    pub quote: String,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct BeliefItem {
    pub id: String,
    pub kind: String,
    pub subject: String,
    pub predicate: String,
    /// The belief in words, rendered by Orbit from its handles.
    pub text: String,
    /// The value, exactly: an entity's name or a literal's recorded bytes.
    pub value: String,
    /// stated | observed | reported | inferred | assumed
    pub basis: String,
    /// confirmed | unconfirmed | disputed
    pub standing: String,
    /// current | superseded | refined | retracted | expired
    pub lifecycle: String,
    pub valid_from: DateTime<Utc>,
    pub valid_to: Option<DateTime<Utc>>,
    pub scope: BTreeMap<String, String>,
    pub confidence: f32,
    pub integrity: String,
    pub sources: Vec<Source>,
    #[serde(skip)]
    pub subject_id: Uuid,
    #[serde(skip)]
    pub slot_key: String,
    /// The literal holding the value, for values copied from evidence.
    #[serde(skip)]
    pub literal_id: Option<Uuid>,
}

impl BeliefItem {
    /// Whether it may be presented as a fact. An inference Orbit drew from repeated choices is
    /// not, until the owner confirms it ([07 §9](../../../docs/architecture/07-consolidation.md)):
    /// it is shown with its label, and never grounds an answer.
    pub fn servable(&self) -> bool {
        self.basis != orbit_core::Basis::Inferred.as_str() || self.standing == "confirmed"
    }
}

type Row = (
    Uuid,
    String,
    Uuid,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    serde_json::Value,
    f32,
    String,
    Option<Uuid>,
);

impl Memory {
    /// The believed versions with these ids, in any lifecycle.
    pub async fn beliefs_by_id(&self, ids: &[Uuid]) -> Result<Vec<BeliefItem>, MemoryError> {
        let subjects: Vec<Uuid> = {
            let mut tx = self.read().await?;
            let s = sqlx::query_scalar(
                "select distinct subject_id from belief where tenant_id = $1 and belief_id = any($2)",
            )
            .bind(self.tenant_id)
            .bind(ids)
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            s
        };
        let wanted: Vec<String> = ids.iter().map(|i| format!("bl_{}", i.simple())).collect();
        let mut items = self.beliefs(&subjects, &[], When::All).await?;
        items.retain(|b| wanted.contains(&b.id));
        Ok(items)
    }

    /// Beliefs about any of `subjects`, for any of `predicates` (all when empty), as `when` asks.
    /// Most specific scope first, then latest valid time.
    pub async fn beliefs(
        &self,
        subjects: &[Uuid],
        predicates: &[String],
        when: When,
    ) -> Result<Vec<BeliefItem>, MemoryError> {
        let mut tx = self.read().await?;
        let (lifecycles, at): (&[&str], Option<DateTime<Utc>>) = match when {
            When::Now => (&["current"], None),
            When::AsOf(t) => (&["current", "superseded"], Some(t)),
            When::First => (&["current", "superseded", "refined"], None),
            When::All => (&["current", "superseded", "refined", "retracted", "expired"], None),
        };
        let lifecycles: Vec<String> = lifecycles.iter().map(|s| s.to_string()).collect();
        let rows: Vec<Row> = sqlx::query_as(
            "select b.belief_id, b.slot_key, b.subject_id, s.canonical_name, b.kind, b.predicate, b.statement_tpl,
                    b.basis::text, b.standing::text, b.lifecycle::text, lower(b.valid), upper(b.valid), b.scope, b.confidence, b.integrity::text,
                    b.object_literal_id
             from belief b join entity s on s.tenant_id = b.tenant_id and s.entity_id = b.subject_id
             where b.tenant_id = $1 and b.subject_id = any($2) and (cardinality($3::text[]) = 0 or b.predicate = any($3))
               and upper_inf(b.believed) and b.lifecycle::text = any($4)
               and ($5::timestamptz is null or b.valid @> $5::timestamptz)
             order by b.slot_key, lower(b.valid)",
        )
        .bind(self.tenant_id)
        .bind(subjects)
        .bind(predicates)
        .bind(&lifecycles)
        .bind(at)
        .fetch_all(&mut *tx)
        .await?;
        let mut rows = rows;
        if when == When::First {
            // Keep the earliest version of each slot.
            let mut seen = std::collections::HashSet::new();
            rows.retain(|r| seen.insert(r.1.clone()));
        }
        let mut items = Vec::new();
        for (
            id,
            slot_key,
            subject_id,
            subject,
            kind,
            predicate,
            tpl,
            basis,
            standing,
            lifecycle,
            from,
            to,
            scope,
            confidence,
            integrity,
            literal_id,
        ) in rows
        {
            let (text, value) = self.render(&mut tx, &tpl).await?;
            items.push(BeliefItem {
                id: format!("bl_{}", id.simple()),
                kind,
                subject,
                predicate,
                text,
                value,
                basis,
                standing,
                lifecycle,
                valid_from: from,
                valid_to: to,
                scope: scope_of(&scope).iter_pairs(),
                confidence,
                integrity,
                sources: self.sources_in(&mut tx, id).await?,
                subject_id,
                slot_key,
                literal_id,
            });
        }
        if when != When::All {
            items.sort_by(|a, b| b.scope.len().cmp(&a.scope.len()).then(b.valid_from.cmp(&a.valid_from)));
        }
        tx.commit().await?;
        Ok(items)
    }

    /// The statement in words, and the object's exact text (the last handle in the template).
    pub(crate) async fn render(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        tpl: &str,
    ) -> Result<(String, String), MemoryError> {
        let handles = orbit_formation::parse_handles(tpl).map_err(|e| MemoryError::Invalid(e.to_string()))?;
        let mut values: HashMap<String, String> = HashMap::new();
        for h in &handles {
            let Ok(id) = Uuid::parse_str(&h.key) else { continue };
            let text: Option<String> = match h.kind {
                HandleKind::Entity => {
                    sqlx::query_scalar("select canonical_name from entity where tenant_id = $1 and entity_id = $2")
                        .bind(self.tenant_id)
                        .bind(id)
                        .fetch_optional(&mut **tx)
                        .await?
                }
                HandleKind::Literal => {
                    sqlx::query_scalar("select exact from literal where tenant_id = $1 and literal_id = $2")
                        .bind(self.tenant_id)
                        .bind(id)
                        .fetch_optional(&mut **tx)
                        .await?
                }
                HandleKind::Belief => None,
            };
            if let Some(t) = text {
                values.insert(h.key.clone(), t);
            }
        }
        let text = render(tpl, |h| values.get(&h.key).cloned()).map_err(|e| MemoryError::Invalid(e.to_string()))?;
        let value = handles
            .last()
            .and_then(|h| values.get(&h.key))
            .cloned()
            .unwrap_or_default();
        Ok((text, value))
    }

    /// The exact words behind a belief version: its supporting claims' content anchors.
    pub(crate) async fn sources_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        belief_id: Uuid,
    ) -> Result<Vec<Source>, sqlx::Error> {
        type SourceRow = (Uuid, DateTime<Utc>, Option<String>, String, Vec<u8>, i32, i32);
        let rows: Vec<SourceRow> = sqlx::query_as(
            "select e.evidence_id, e.occurred_at, s.app, e.author_role, e.content, a.byte_start, a.byte_end
             from justification j
             join claim c on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
             join claim_anchor a on a.tenant_id = c.tenant_id and a.claim_id = c.claim_id and a.role = 'content'
             join evidence e on e.tenant_id = a.tenant_id and e.evidence_id = a.evidence_id
             join source s on s.tenant_id = e.tenant_id and s.source_id = e.source_id
             where j.tenant_id = $1 and j.belief_id = $2 and j.role = 'supports'
               and e.content is not null and e.erased_at is null
             order by e.occurred_at",
        )
        .bind(self.tenant_id)
        .bind(belief_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, at, via, role, content, start, end)| {
                let quote = content
                    .get(start as usize..end as usize)
                    .map(|b| String::from_utf8_lossy(b).into_owned())?;
                Some(Source {
                    evidence_id: format!("ev_{}", id.simple()),
                    at,
                    via,
                    role,
                    quote,
                })
            })
            .collect())
    }

    /// Assistant suggestions about these subjects that no one has ratified: things discussed but
    /// not decided. Returned as (subject, predicate, value, quote).
    pub async fn undecided(
        &self,
        subjects: &[Uuid],
        predicates: &[String],
    ) -> Result<Vec<(String, String, String, Source)>, MemoryError> {
        let mut tx = self.read().await?;
        type R = (Uuid, String, String, String);
        let rows: Vec<R> = sqlx::query_as(
            "select c.claim_id, s.canonical_name, c.predicate, c.statement_tpl from claim c
             join entity s on s.tenant_id = c.tenant_id and s.entity_id = c.subject_id
             where c.tenant_id = $1 and c.subject_id = any($2) and (cardinality($3::text[]) = 0 or c.predicate = any($3))
               and c.act = 'hypothesize' and c.retracted_at is null
               and not exists (select 1 from belief b where b.tenant_id = c.tenant_id and b.subject_id = c.subject_id
                                and b.predicate = c.predicate and b.lifecycle = 'current' and upper_inf(b.believed))",
        )
        .bind(self.tenant_id)
        .bind(subjects)
        .bind(predicates)
        .fetch_all(&mut *tx)
        .await?;
        let mut out = Vec::new();
        for (claim_id, subject, predicate, tpl) in rows {
            let (_, value) = self.render(&mut tx, &tpl).await?;
            type A = (Uuid, DateTime<Utc>, Option<String>, String, Vec<u8>, i32, i32);
            let anchor: Option<A> = sqlx::query_as(
                "select e.evidence_id, e.occurred_at, s.app, e.author_role, e.content, a.byte_start, a.byte_end
                 from claim_anchor a join claim c using (tenant_id, claim_id)
                 join evidence e on e.tenant_id = a.tenant_id and e.evidence_id = a.evidence_id
                 join source s on s.tenant_id = e.tenant_id and s.source_id = e.source_id
                 where a.tenant_id = $1 and a.claim_id = $2 and a.role = 'content' and e.content is not null limit 1",
            )
            .bind(self.tenant_id)
            .bind(claim_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((id, at, via, role, content, start, end)) = anchor
                && let Some(q) = content.get(start as usize..end as usize)
            {
                let source = Source {
                    evidence_id: format!("ev_{}", id.simple()),
                    at,
                    via,
                    role,
                    quote: String::from_utf8_lossy(q).into_owned(),
                };
                out.push((subject, predicate, value, source));
            }
        }
        tx.commit().await?;
        Ok(out)
    }

    /// Known entities named in a piece of text.
    pub async fn mentioned(&self, text: &str) -> Result<Vec<crate::entity::Mention>, MemoryError> {
        let mut tx = self.read().await?;
        let found = crate::entity::mentioned(&mut tx, self.tenant_id, text).await?;
        tx.commit().await?;
        Ok(found)
    }

    /// Entities one current belief away from any of `ids`, in either direction: the next hop of
    /// a chain such as person → project → service.
    pub async fn neighbours(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, MemoryError> {
        let mut tx = self.read().await?;
        let found = sqlx::query_scalar(
            "select distinct n from (
               select object_entity_id as n from belief where tenant_id = $1 and subject_id = any($2)
                 and object_entity_id is not null and lifecycle = 'current' and upper_inf(believed)
               union
               select subject_id from belief where tenant_id = $1 and object_entity_id = any($2)
                 and lifecycle = 'current' and upper_inf(believed)
             ) x where not (n = any($2))",
        )
        .bind(self.tenant_id)
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(found)
    }
}

/// The pairs of a scope, for output.
trait Pairs {
    fn iter_pairs(&self) -> BTreeMap<String, String>;
}

impl Pairs for orbit_core::Scope {
    fn iter_pairs(&self) -> BTreeMap<String, String> {
        serde_json::from_value(serde_json::to_value(self).expect("a scope serialises")).unwrap_or_default()
    }
}
