//! Recall. Phase 0: search over raw evidence (by meaning and by words), and exact-string lookup.
//!
//! This is the baseline every later layer must beat. See
//! `docs/architecture/08-retrieval.md` and `docs/validation/15-evaluation.md`.

pub mod exact;
pub mod search;
pub mod slot;
mod text;

pub use exact::{ExactMatch, ExactRequest, ExactResult, LiteralRole};
pub use search::{Channel, Hit, SearchRequest, SearchResult};

use orbit_embed::Embedder;
use orbit_memory::Memory;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What a recall returns alongside its items. `not_found` is a real answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Grounded,
    Partial,
    Conflicting,
    NotFound,
}

#[derive(Debug, thiserror::Error)]
pub enum RecallError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Memory(#[from] orbit_memory::MemoryError),
}

/// Recall over one brain, backed by PostgreSQL.
#[derive(Clone)]
pub struct Recall {
    pool: PgPool,
    tenant_id: Uuid,
    /// Embeds queries for the dense channel; without one, search is by words only.
    embedder: Option<Arc<dyn Embedder>>,
    /// Beliefs, for the slot channel.
    memory: Memory,
    /// The graph, for spreading activation from what matched to what is connected.
    graph: Arc<orbit_graph::GraphCache>,
    /// Off only for ablations: then nothing connected is returned.
    spreading: bool,
}

impl Recall {
    pub fn new(pool: PgPool, tenant_id: Uuid, embedder: Option<Arc<dyn Embedder>>) -> Self {
        let memory = Memory::new(pool.clone(), tenant_id);
        let graph = Arc::new(orbit_graph::GraphCache::new(pool.clone(), tenant_id));
        Self {
            pool,
            tenant_id,
            embedder,
            memory,
            graph,
            spreading: true,
        }
    }

    /// The same recall without spreading activation, to measure what it adds.
    pub fn without_spreading(mut self) -> Self {
        self.spreading = false;
        self
    }

    async fn begin(&self) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("select set_config('orbit.tenant_id', $1, true)")
            .bind(self.tenant_id.to_string())
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }
}
