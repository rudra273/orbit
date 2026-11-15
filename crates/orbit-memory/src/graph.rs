//! The brain as a graph, and the numbers that sum it up, for the owner's UI.
//!
//! [`Memory::brain`] returns every current belief as an edge: from its subject to the entity it
//! names, or to a leaf holding its literal value. [`Memory::overview`] counts what the brain holds:
//! by basis, standing and kind, month by month, and the things most is known about.
//!
//! Both read under the reader's grant, so a client's view shows only what its grant admits.

use crate::{Memory, MemoryError};
use chrono::{DateTime, Utc};
use orbit_formation::{HandleKind, parse_handles, render};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// One thing in the graph.
#[derive(Clone, Debug, Serialize)]
pub struct GraphNode {
    /// An entity's id (simple form), or `v:<belief>` for a literal value.
    pub id: String,
    pub label: String,
    /// The entity type (self, project, person, technology, …), or `value`.
    pub kind: String,
    /// The entity, for links to it; `None` for a value.
    #[serde(skip)]
    pub entity: Option<Uuid>,
}

/// One current belief, drawn from its subject to its object.
#[derive(Clone, Debug, Serialize)]
pub struct GraphEdge {
    /// `bl_…`
    pub belief: String,
    pub from: String,
    pub to: String,
    pub predicate: String,
    pub text: String,
    pub basis: String,
    pub standing: String,
    pub negated: bool,
}

/// The current beliefs as a graph.
#[derive(Clone, Debug, Default, Serialize)]
pub struct BrainGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    /// Current beliefs left out to keep the drawing readable.
    pub omitted: i64,
}

/// What the brain holds, in numbers.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Overview {
    pub beliefs: i64,
    pub entities: i64,
    pub projects: i64,
    pub conversations: i64,
    pub turns: i64,
    pub first_turn: Option<DateTime<Utc>>,
    pub last_turn: Option<DateTime<Utc>>,
    /// (basis, count), all five, in order.
    pub by_basis: Vec<(String, i64)>,
    /// (standing, count): confirmed, unconfirmed, disputed.
    pub by_standing: Vec<(String, i64)>,
    /// (kind, count), most first.
    pub by_kind: Vec<(String, i64)>,
    /// (month as `YYYY-MM`, beliefs that became valid then), oldest first, the last 12.
    pub by_month: Vec<(String, i64)>,
    /// (entity, name, type, current beliefs touching it), most first.
    pub hubs: Vec<(Uuid, String, String, i64)>,
    /// Beliefs superseded, retracted or expired: what Orbit has learnt has changed.
    pub changed: i64,
    pub open_reviews: i64,
}

const BASES: [&str; 5] = ["stated", "observed", "reported", "inferred", "assumed"];
const STANDINGS: [&str; 3] = ["confirmed", "unconfirmed", "disputed"];

type EdgeRow = (Uuid, Uuid, String, String, Option<Uuid>, String, String, String, bool);

impl Memory {
    /// Current beliefs as a graph, at most `limit` of them: the user's own first, then the
    /// most connected subjects. With `focus`, the beliefs that touch that entity and what is known
    /// about each thing they link it to (a hub's own many links are left out).
    pub async fn brain(&self, limit: i64, focus: Option<Uuid>) -> Result<BrainGraph, MemoryError> {
        let mut tx = self.read().await?;
        let rows: Vec<EdgeRow> = sqlx::query_as(
            "with cur as (
               select b.* from belief b
               where b.tenant_id = $1 and b.lifecycle = 'current' and upper_inf(b.believed)
             ), near as (
               select subject_id as id from cur where $3::uuid is not null
                 and (subject_id = $3 or object_entity_id = $3)
               union select object_entity_id from cur where $3::uuid is not null
                 and (subject_id = $3 or object_entity_id = $3) and object_entity_id is not null
             ), degree as (
               select id, count(*) as n from (
                 select subject_id as id from cur union all
                 select object_entity_id from cur where object_entity_id is not null) d
               group by id
             )
             select c.belief_id, c.subject_id, s.canonical_name, s.type, c.object_entity_id,
                    c.predicate, c.statement_tpl, c.basis::text || '|' || c.standing::text, c.negated
             from cur c join entity s on s.tenant_id = c.tenant_id and s.entity_id = c.subject_id
             left join degree d on d.id = c.subject_id
             where $3::uuid is null or c.subject_id = $3 or c.object_entity_id = $3
                or c.subject_id in (select id from near)
             order by (s.type = 'self') desc, d.n desc nulls last, c.subject_id, c.predicate
             limit $2",
        )
        .bind(self.tenant_id)
        .bind(limit)
        .bind(focus)
        .fetch_all(&mut *tx)
        .await?;
        let total: i64 = sqlx::query_scalar(
            "select count(*) from belief where tenant_id = $1 and lifecycle = 'current' and upper_inf(believed)",
        )
        .bind(self.tenant_id)
        .fetch_one(&mut *tx)
        .await?;

        // Resolve every handle in one query per kind, instead of one per belief.
        let mut entity_ids = HashSet::new();
        let mut literal_ids = HashSet::new();
        for (_, subject, _, _, object, _, tpl, _, _) in &rows {
            entity_ids.insert(*subject);
            entity_ids.extend(*object);
            for h in parse_handles(tpl).map_err(|e| MemoryError::Invalid(e.to_string()))? {
                if let Ok(id) = Uuid::parse_str(&h.key) {
                    match h.kind {
                        HandleKind::Entity => entity_ids.insert(id),
                        HandleKind::Literal => literal_ids.insert(id),
                        HandleKind::Belief => false,
                    };
                }
            }
        }
        let entity_ids: Vec<Uuid> = entity_ids.into_iter().collect();
        let literal_ids: Vec<Uuid> = literal_ids.into_iter().collect();
        let entities: Vec<(Uuid, String, String)> = sqlx::query_as(
            "select entity_id, canonical_name, type from entity where tenant_id = $1 and entity_id = any($2)",
        )
        .bind(self.tenant_id)
        .bind(&entity_ids)
        .fetch_all(&mut *tx)
        .await?;
        let literals: Vec<(Uuid, String)> =
            sqlx::query_as("select literal_id, exact from literal where tenant_id = $1 and literal_id = any($2)")
                .bind(self.tenant_id)
                .bind(&literal_ids)
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;

        let entities: HashMap<Uuid, (String, String)> = entities
            .into_iter()
            .map(|(id, name, kind)| (id, (name, kind)))
            .collect();
        let names: HashMap<Uuid, String> = entities
            .iter()
            .map(|(id, (name, _))| (*id, name.clone()))
            .chain(literals)
            .collect();
        let name = |key: &str| Uuid::parse_str(key).ok().and_then(|id| names.get(&id).cloned());

        let mut graph = BrainGraph {
            omitted: (total - rows.len() as i64).max(0),
            ..Default::default()
        };
        let mut seen = HashSet::new();
        let mut node = |graph: &mut BrainGraph, id: Uuid| -> String {
            let key = id.simple().to_string();
            if seen.insert(key.clone()) {
                let (label, kind) = entities
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| ("?".into(), "thing".into()));
                graph.nodes.push(GraphNode {
                    id: key.clone(),
                    label,
                    kind,
                    entity: Some(id),
                });
            }
            key
        };
        for (belief, subject, _, _, object, predicate, tpl, labels, negated) in rows {
            let handles = parse_handles(&tpl).map_err(|e| MemoryError::Invalid(e.to_string()))?;
            let text = render(&tpl, |h| name(&h.key)).unwrap_or_else(|_| predicate.replace('_', " "));
            let from = node(&mut graph, subject);
            let to = match object {
                Some(o) => node(&mut graph, o),
                None => {
                    let value = handles.last().and_then(|h| name(&h.key)).unwrap_or_default();
                    let key = format!("v:{}", belief.simple());
                    graph.nodes.push(GraphNode {
                        id: key.clone(),
                        label: value,
                        kind: "value".into(),
                        entity: None,
                    });
                    key
                }
            };
            let (basis, standing) = labels.split_once('|').unwrap_or((&labels, ""));
            graph.edges.push(GraphEdge {
                belief: format!("bl_{}", belief.simple()),
                from,
                to,
                predicate,
                text,
                basis: basis.into(),
                standing: standing.into(),
                negated,
            });
        }
        Ok(graph)
    }

    /// The brain in numbers.
    pub async fn overview(&self) -> Result<Overview, MemoryError> {
        let mut tx = self.read().await?;
        let tenant = self.tenant_id;
        let (beliefs, changed): (i64, i64) = sqlx::query_as(
            "select count(*) filter (where lifecycle = 'current'),
                    count(*) filter (where lifecycle in ('superseded', 'retracted', 'expired'))
             from belief where tenant_id = $1 and upper_inf(believed)",
        )
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
        let (entities, projects): (i64, i64) = sqlx::query_as(
            "select count(*) filter (where type <> 'project'), count(*) filter (where type = 'project')
             from entity where tenant_id = $1",
        )
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
        let (conversations, turns, first_turn, last_turn): (i64, i64, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
            sqlx::query_as(
                "select count(distinct source_id), count(*), min(occurred_at), max(occurred_at)
                 from evidence where tenant_id = $1 and erased_at is null",
            )
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await?;
        let grouped = |column: &str| {
            format!(
                "select {column}::text, count(*) from belief
                 where tenant_id = $1 and lifecycle = 'current' and upper_inf(believed) group by 1 order by 2 desc"
            )
        };
        let basis: HashMap<String, i64> = sqlx::query_as::<_, (String, i64)>(&grouped("basis"))
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
        let standing: HashMap<String, i64> = sqlx::query_as::<_, (String, i64)>(&grouped("standing"))
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
        let by_kind: Vec<(String, i64)> = sqlx::query_as(&grouped("kind"))
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await?;
        let mut by_month: Vec<(String, i64)> = sqlx::query_as(
            "select to_char(date_trunc('month', lower(valid)), 'YYYY-MM'), count(*) from belief
             where tenant_id = $1 and upper_inf(believed) and lower(valid) is not null
             group by 1 order by 1 desc limit 12",
        )
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await?;
        by_month.reverse();
        let hubs: Vec<(Uuid, String, String, i64)> = sqlx::query_as(
            "select e.entity_id, e.canonical_name, e.type, count(*) from (
               select subject_id as id from belief
                 where tenant_id = $1 and lifecycle = 'current' and upper_inf(believed)
               union all
               select object_entity_id from belief
                 where tenant_id = $1 and lifecycle = 'current' and upper_inf(believed) and object_entity_id is not null
             ) d join entity e on e.tenant_id = $1 and e.entity_id = d.id
             group by 1, 2, 3 order by 4 desc, 2 limit 6",
        )
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await?;
        let open_reviews: i64 =
            sqlx::query_scalar("select count(*) from review_item where tenant_id = $1 and resolved_at is null")
                .bind(tenant)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        let ordered = |names: &[&str], counts: &HashMap<String, i64>| {
            names
                .iter()
                .map(|n| (n.to_string(), counts.get(*n).copied().unwrap_or(0)))
                .collect()
        };
        Ok(Overview {
            beliefs,
            entities,
            projects,
            conversations,
            turns,
            first_turn,
            last_turn,
            by_basis: ordered(&BASES, &basis),
            by_standing: ordered(&STANDINGS, &standing),
            by_kind,
            by_month,
            hubs,
            changed,
            open_reviews,
        })
    }
}
