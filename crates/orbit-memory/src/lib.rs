//! Claims and beliefs (L1 and L2 of [05](../../../docs/architecture/05-memory-model.md)).
//!
//! - [`intake`]: proposals from a connected AI become verified claims with byte anchors.
//! - [`revise`]: a slot's claims are replayed into versioned beliefs, stored bitemporally.
//! - [`query`]: beliefs by subject and predicate — now, as of a time, or first — with quotes.
//! - [`queue`]: unprocessed conversation handed to connected AIs for extraction.
//! - [`write`]: notes and corrections written by AI clients on the user's behalf.
//! - [`project`]: project bindings, the living brief, and what changed since a time.
//! - [`checkpoint`]: working memory — where work stands, for the next agent.
//! - [`weave`]: choosing what fits a token budget, at what resolution.
//! - [`intention`]: prospective memory — what the user said they would do, and when to bring it up.
//! - [`consolidate`]: association and entity judgements by connected AIs, validated by Orbit.
//! - [`catalog`] and [`entity`]: the predicate registry and entity resolution.
//!
//! Orbit itself runs no model here: extraction is done by whichever AI is connected, and every
//! claim it proposes is checked mechanically before it is admitted.

pub mod catalog;
pub mod checkpoint;
pub mod consolidate;
pub mod echo;
pub mod entity;
pub mod intake;
pub mod intention;
pub mod project;
pub mod proposal;
pub mod query;
pub mod queue;
pub mod revise;
pub mod weave;
pub mod write;

pub use checkpoint::{Checkpoint, CheckpointRequest};
pub use consolidate::{ConsolidationTask, Judgment, JudgmentOutcome};
pub use entity::EntityRef;
pub use intention::{IntendRequest, IntentionItem, IntentionStatus};
pub use project::{Brief, BriefLine, BriefSection, ProjectHints};
pub use proposal::{Act, ClaimOutcome, ClaimProposal, Object, QuoteRef, Speaker};
pub use query::{BeliefItem, Source, When};
pub use queue::{ExtractionTask, TaskResult, TaskTurn};
pub use write::{ClaimFields, CorrectAction, CorrectRequest, CorrectResult, RememberRequest, RememberResult, SaidBy};

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Invalid(String),
}

/// The claims and beliefs of one brain.
#[derive(Clone)]
pub struct Memory {
    pool: PgPool,
    tenant_id: Uuid,
}

impl Memory {
    pub fn new(pool: PgPool, tenant_id: Uuid) -> Self {
        Self { pool, tenant_id }
    }

    /// A transaction scoped to this brain, serialised against other writers of its beliefs.
    async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let tenant = self.tenant_id.to_string();
        sqlx::query("select set_config('orbit.tenant_id', $1, true)")
            .bind(&tenant)
            .execute(&mut *tx)
            .await?;
        sqlx::query("select pg_advisory_xact_lock(hashtextextended('memory:' || $1, 0))")
            .bind(&tenant)
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    /// A read-only transaction scoped to this brain.
    async fn read(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("select set_config('orbit.tenant_id', $1, true)")
            .bind(self.tenant_id.to_string())
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }
}
