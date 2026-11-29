//! Background tasks that keep the indexes up to date with the ledger.

use crate::{embeddings::EmbeddingSettings, writes::WriteGate};
use orbit_embed::EmbedError;
use orbit_index::{DenseIndexer, IndexError, RawIndexer};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

const RAW_BATCH: i64 = 500;
/// Feed entries per dense round; each round is one or a few provider requests.
const DENSE_BATCH: i64 = 200;

/// Full-text and literal indexing.
pub async fn raw(indexer: RawIndexer, writes: Arc<WriteGate>) {
    loop {
        let result = {
            let _permit = writes.wait().await;
            indexer.run_once(RAW_BATCH).await
        };
        match result {
            Ok(n) if n > 0 => tracing::debug!(indexed = n, "raw index advanced"),
            Ok(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            Err(error) => {
                tracing::error!(%error, "raw indexing failed; retrying");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

/// Beliefs resting on claims that were retracted since (erased evidence) are recomputed.
pub async fn settle(memory: orbit_memory::Memory, writes: Arc<WriteGate>) {
    loop {
        let result = {
            let _permit = writes.wait().await;
            memory.settle().await
        };
        match result {
            Ok(n) if n > 0 => tracing::info!(slots = n, "beliefs recomputed after retraction"),
            Ok(_) => {}
            Err(error) => tracing::error!(%error, "settling beliefs failed"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Segmentation and salience: new turns are assigned to episodes, and episodes to tiers.
pub async fn episodes(memory: orbit_memory::Memory, writes: Arc<WriteGate>) {
    loop {
        let result = {
            let _permit = writes.wait().await;
            memory.segment_once().await
        };
        match result {
            Ok(n) if n > 0 => tracing::debug!(conversations = n, "episodes advanced"),
            Ok(_) => tokio::time::sleep(Duration::from_secs(2)).await,
            Err(error) => {
                tracing::error!(%error, "segmentation failed; retrying");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

/// Embedding. A failing provider only delays the dense channel; it backs off up to five minutes.
pub async fn dense(pool: PgPool, tenant: Uuid, writes: Arc<WriteGate>, settings: Arc<EmbeddingSettings>) {
    let mut selection = settings.subscribe();
    loop {
        let selected = *selection.borrow_and_update();
        if let Some(index) = selected {
            let space = settings.space_at(index);
            let batch = if space.hosted { DENSE_BATCH } else { 32 };
            let indexer = DenseIndexer::new(pool.clone(), tenant, space.clone(), settings.clone());
            tokio::select! {
                biased;
                _ = selection.changed() => {},
                _ = index_space(indexer, &writes, batch) => {},
            }
        } else if selection.changed().await.is_err() {
            return;
        }
    }
}

async fn index_space(indexer: DenseIndexer, writes: &WriteGate, batch: i64) {
    loop {
        let result = {
            let _permit = writes.wait().await;
            indexer.register().await
        };
        match result {
            Ok(state) => {
                tracing::info!(?state, "dense channel on");
                break;
            }
            Err(error) => tracing::error!(%error, "dense registration failed; retrying"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let mut backoff = Duration::from_secs(10);
    loop {
        let result = {
            let _permit = writes.wait().await;
            indexer.run_once(batch).await
        };
        match result {
            Ok(n) => {
                backoff = Duration::from_secs(10);
                if n > 0 {
                    tracing::debug!(chunks = n, "dense index advanced");
                } else {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            Err(IndexError::Embed(EmbedError::Disabled)) => return,
            Err(error) => {
                tracing::error!(%error, retry_in = ?backoff, "dense indexing failed");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
            }
        }
    }
}
