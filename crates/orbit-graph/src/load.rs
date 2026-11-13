//! Projecting one brain's graph from PostgreSQL, the system of record, into memory
//! ([12 §4](../../../docs/system-design/12-system-design.md)), and keeping it fresh.
//!
//! Nodes: entities, believed versions (every lifecycle, so evolution can be walked) and
//! conversation turns. Edges: a belief to the entities it is about, to the turns that support
//! it, and to the versions it replaced or refined; each turn to the next one in its
//! conversation. The projection is rebuilt when beliefs or evidence change; incremental
//! maintenance replaces the rebuild when a brain is large enough to need it.

use crate::graph::{EdgeKind, Graph, Node, NodeKind};
use chrono::{DateTime, Utc};
use orbit_core::{Access, access::db};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};
use uuid::Uuid;

/// How much a node's channel lets it conduct.
fn trust(integrity: &str) -> f32 {
    match integrity {
        "user_direct" => 1.0,
        "user_artifact" => 0.9,
        "user_relayed" => 0.8,
        "agent" => 0.5,
        _ => 0.3,
    }
}

/// Builds the graph of one brain as `access` sees it. Under a grant the database hides what is
/// outside it, so the walk never passes through a hidden node (the mask is inside the walk, not
/// a filter on its results).
pub async fn load(pool: &PgPool, tenant: Uuid, access: &Access) -> Result<Graph, sqlx::Error> {
    let mut tx = db::read(pool, tenant, access).await?;
    let mut g = Graph::default();

    let entities: Vec<(Uuid, String)> = sqlx::query_as("select entity_id, type from entity")
        .fetch_all(&mut *tx)
        .await?;
    for (id, kind) in entities {
        g.node(Node {
            id,
            kind: NodeKind::Entity,
            trust: 1.0,
            valid_from: None,
            valid_to: None,
            slot: None,
            stop: kind == "self",
        });
    }

    type BeliefRow = (
        Uuid,
        String,
        Uuid,
        Uuid,
        Option<Uuid>,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
        String,
        serde_json::Value,
    );
    let beliefs: Vec<BeliefRow> = sqlx::query_as(
        "select belief_id, slot_key, version_key, subject_id, object_entity_id, lower(valid), upper(valid), integrity::text, links
         from belief where upper_inf(believed)",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut by_version: HashMap<Uuid, u32> = HashMap::new();
    for (id, slot, version, subject, object, from, to, integrity, _) in &beliefs {
        let b = g.node(Node {
            id: *id,
            kind: NodeKind::Belief,
            trust: trust(integrity),
            valid_from: Some(*from),
            valid_to: *to,
            slot: Some(slot.clone()),
            stop: false,
        });
        by_version.insert(*version, b);
        for e in [Some(*subject), *object].into_iter().flatten() {
            if let Some(n) = g.get(e) {
                g.link(b, n, EdgeKind::About, 1.0);
            }
        }
    }
    for (id, .., links) in &beliefs {
        let Some(b) = g.get(*id) else { continue };
        for link in links.as_array().into_iter().flatten() {
            let kind = match link["kind"].as_str() {
                Some("supersedes" | "corrects" | "overrides") => EdgeKind::Supersedes,
                Some("refines" | "specializes" | "generalizes" | "overlaps") => EdgeKind::Refines,
                _ => continue,
            };
            if let Some(target) = link["target"].as_str().and_then(|t| Uuid::parse_str(t).ok())
                && let Some(&other) = by_version.get(&target)
            {
                g.link(b, other, kind, 1.0);
            }
        }
    }

    type TurnRow = (Uuid, Uuid, String);
    let turns: Vec<TurnRow> = sqlx::query_as(
        "select evidence_id, source_id, integrity::text from evidence
         where erased_at is null and content is not null and author_role in ('user', 'assistant')
         order by source_id, seq",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut previous: Option<(Uuid, u32)> = None;
    for (id, source, integrity) in turns {
        let n = g.node(Node {
            id,
            kind: NodeKind::Evidence,
            trust: trust(&integrity),
            valid_from: None,
            valid_to: None,
            slot: None,
            stop: false,
        });
        if let Some((s, p)) = previous
            && s == source
        {
            g.link(p, n, EdgeKind::Next, 1.0);
        }
        previous = Some((source, n));
    }

    let support: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select distinct j.belief_id, a.evidence_id from justification j
         join claim_anchor a on a.tenant_id = j.tenant_id and a.claim_id = j.claim_id and a.role = 'content'
         where j.role = 'supports'",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (belief, evidence) in support {
        if let (Some(b), Some(e)) = (g.get(belief), g.get(evidence)) {
            g.link(b, e, EdgeKind::SupportedBy, 1.0);
        }
    }
    // Reasons and rejected options, linked to the decision they are about (scope `about`).
    let rationale: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        "select r.belief_id, d.belief_id, r.predicate from belief r
         join belief d on d.tenant_id = r.tenant_id and d.subject_id = r.subject_id
                      and d.predicate = r.scope->>'about' and upper_inf(d.believed)
         where upper_inf(r.believed) and r.predicate in ('chose_because', 'rejected_option')",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (r, d, predicate) in rationale {
        let kind = if predicate == "chose_because" {
            EdgeKind::RationaleFor
        } else {
            EdgeKind::AlternativeTo
        };
        if let (Some(r), Some(d)) = (g.get(r), g.get(d)) {
            g.link(r, d, kind, 1.0);
        }
    }

    // Consolidation: inferred associations between beliefs, and entities judged the same.
    let associated: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select a_id, b_id from consolidation_judgment where kind = 'associate' and verdict = 'related'",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (a, b) in associated {
        if let (Some(a), Some(b)) = (g.get(a), g.get(b)) {
            g.link(a, b, EdgeKind::Associated, 1.0);
        }
    }
    let same: Vec<(Uuid, Uuid, f32)> =
        sqlx::query_as("select a_id, b_id, confidence from entity_link where relation = 'same_as'")
            .fetch_all(&mut *tx)
            .await?;
    for (a, b, confidence) in same {
        if let (Some(a), Some(b)) = (g.get(a), g.get(b)) {
            g.link(a, b, EdgeKind::SameAs, confidence);
        }
    }
    tx.commit().await?;
    g.mark_hubs();
    Ok(g)
}

/// The graph of one brain, rebuilt only when what it is built from has changed.
/// Graphs kept at once, one per distinct view (the owner's, and each grant's policy).
const VIEWS: usize = 16;

/// The graph of one brain, rebuilt when the brain changes, kept per view: a client's graph is
/// built from what its grant admits, and never shared with another view.
pub struct GraphCache {
    pool: PgPool,
    tenant: Uuid,
    /// Policy key → (change token, graph).
    views: RwLock<HashMap<String, (String, Arc<Graph>)>>,
}

impl GraphCache {
    pub fn new(pool: PgPool, tenant: Uuid) -> Self {
        Self {
            pool,
            tenant,
            views: RwLock::new(HashMap::new()),
        }
    }

    /// The graph as of now, as `access` sees it.
    pub async fn get(&self, access: &Access) -> Result<Arc<Graph>, sqlx::Error> {
        let token = self.token().await?;
        let key = access.policy_key();
        if let Some((t, g)) = self.views.read().expect("graph lock").get(&key)
            && *t == token
        {
            return Ok(g.clone());
        }
        let graph = Arc::new(load(&self.pool, self.tenant, access).await?);
        let mut views = self.views.write().expect("graph lock");
        views.retain(|_, (t, _)| *t == token);
        if views.len() >= VIEWS {
            views.clear();
        }
        views.insert(key, (token, graph.clone()));
        Ok(graph)
    }

    /// Changes whenever a belief row or a piece of evidence is added or closed.
    async fn token(&self) -> Result<String, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("select set_config('orbit.tenant_id', $1, true)")
            .bind(self.tenant.to_string())
            .execute(&mut *tx)
            .await?;
        let token: String = sqlx::query_scalar(
            "select (select count(*) from belief)::text || ':' || (select count(*) from belief where upper_inf(believed))::text
                 || ':' || coalesce((select max(chain_seq) from evidence), 0)::text
                 || ':' || (select count(*) from evidence where erased_at is not null)::text
                 || ':' || (select count(*) from consolidation_judgment)::text
                 || ':' || (select count(*) from entity_link)::text",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(token)
    }
}
