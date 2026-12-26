//! Claims and beliefs (L1 and L2 of [05](../../../docs/architecture/05-memory-model.md)).
//!
//! - [`api`]: the tool-shaped operations (context, timeline, project) REST and MCP share.
//! - [`intake`]: proposals from a connected AI become verified claims with byte anchors.
//! - [`revise`]: a slot's claims are replayed into versioned beliefs, stored bitemporally.
//! - [`query`]: beliefs by subject and predicate — now, as of a time, or first — with quotes.
//! - [`episode`]: conversations cut into episodes, each with a salience and a processing tier.
//! - [`queue`]: unprocessed episodes handed to connected AIs for extraction.
//! - [`write`]: notes and corrections written by AI clients on the user's behalf.
//! - [`project`]: project bindings, the living brief, and what changed since a time.
//! - [`checkpoint`]: working memory — where work stands, for the next agent.
//! - [`compartment`]: which project a write lands in, checked against the writer's grant.
//! - [`weave`]: choosing what fits a token budget, at what resolution.
//! - [`intention`]: prospective memory — what the user said they would do, and when to bring it up.
//! - [`consolidate`]: association, entity and induction judgements by connected AIs, validated by Orbit.
//! - [`induce`]: `inferred` beliefs from choices the user keeps making, served only once confirmed.
//! - [`graph`]: the current beliefs as a graph, and the brain in numbers, for the owner's UI.
//! - [`review`]: the owner's review queue, and one belief walked down to its claims and quotes.
//! - [`catalog`] and [`entity`]: the predicate registry and entity resolution.
//!
//! Orbit itself runs no model here: extraction is done by whichever AI is connected, and every
//! claim it proposes is checked mechanically before it is admitted.

pub mod api;
pub mod catalog;
pub mod checkpoint;
pub mod compartment;
pub mod consolidate;
mod digest;
pub mod echo;
pub mod entity;
pub mod episode;
pub mod graph;
pub mod induce;
pub mod intake;
pub mod intention;
pub mod project;
pub mod proposal;
pub mod query;
pub mod queue;
pub mod review;
pub mod revise;
pub mod weave;
pub mod write;

pub use checkpoint::{Checkpoint, CheckpointRequest};
pub use consolidate::{ConsolidationTask, Judgment, JudgmentOutcome, Pattern};
pub use entity::EntityRef;
pub use episode::Formation;
pub use graph::{BrainGraph, GraphEdge, GraphNode, Overview};
pub use intention::{IntendRequest, IntentionItem, IntentionStatus};
pub use project::{Brief, BriefLine, BriefSection, ProjectHints};
pub use proposal::{Act, ClaimOutcome, ClaimProposal, Object, QuoteRef, Speaker};
pub use query::{BeliefItem, Source, When};
pub use queue::{ExtractionTask, TaskResult, TaskTurn};
pub use review::{BeliefDetail, ClaimView, QuoteView, ReviewItem};
pub use write::{ClaimFields, CorrectAction, CorrectRequest, CorrectResult, RememberRequest, RememberResult, SaidBy};

use orbit_core::{Access, access::db};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Invalid(String),
}

/// The claims and beliefs of one brain, as one reader sees them.
#[derive(Clone)]
pub struct Memory {
    pool: PgPool,
    tenant_id: Uuid,
    /// Whose view reads take: the owner's, or a client's grant.
    access: Access,
    /// How conversations become episodes and tiers.
    formation: Formation,
}

impl Memory {
    /// The owner's view.
    pub fn new(pool: PgPool, tenant_id: Uuid) -> Self {
        Self {
            pool,
            tenant_id,
            access: Access::Owner,
            formation: Formation::default(),
        }
    }

    /// The same brain with different segmentation and salience settings (for measuring them).
    pub fn with_formation(&self, formation: Formation) -> Self {
        Self {
            formation,
            ..self.clone()
        }
    }

    /// The same brain as seen under `access`: reads see only what it admits, and writes must
    /// land inside it.
    pub fn with_access(&self, access: Access) -> Self {
        Self { access, ..self.clone() }
    }

    pub fn access(&self) -> &Access {
        &self.access
    }

    /// A transaction for Orbit's own work on this brain (full visibility), serialised against
    /// other writers of its beliefs. The grant is in its settings for explicit filters.
    async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = db::system(&self.pool, self.tenant_id, &self.access).await?;
        sqlx::query("select pg_advisory_xact_lock(hashtextextended('memory:' || $1, 0))")
            .bind(self.tenant_id.to_string())
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    /// A transaction for reading on the reader's behalf: under a grant, the database hides
    /// everything outside it.
    async fn read(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        db::read(&self.pool, self.tenant_id, &self.access).await
    }
}
