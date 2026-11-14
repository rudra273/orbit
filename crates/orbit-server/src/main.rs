//! `orbit-server`: runs the engine for one brain.

use anyhow::Context;
use orbit_embed::{Embedder, OpenRouter, QueryCache};
use orbit_index::{DenseIndexer, RawIndexer};
use orbit_ledger::MIGRATOR;
use orbit_server::{AppState, config, indexing, routes};
use std::sync::Arc;

/// Distinct query vectors kept in memory (~16 KB each at 4096 dimensions).
const QUERY_CACHE: usize = 2_048;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let config = config::Config::from_env()?;

    let pool = sqlx::PgPool::connect(&config.database_url)
        .await
        .context("cannot connect to PostgreSQL")?;
    MIGRATOR.run(&pool).await.context("migrations failed")?;

    tokio::spawn(indexing::raw(RawIndexer::new(pool.clone(), config.tenant_id)));
    tokio::spawn(indexing::settle(orbit_memory::Memory::new(
        pool.clone(),
        config.tenant_id,
    )));
    tokio::spawn(indexing::episodes(orbit_memory::Memory::new(
        pool.clone(),
        config.tenant_id,
    )));

    let embedder: Option<Arc<dyn Embedder>> = match &config.embedding {
        Some(embedding) => {
            let embedder: Arc<dyn Embedder> = Arc::new(OpenRouter::new(
                embedding.openrouter_key.clone(),
                embedding.providers.clone(),
            )?);
            let indexer = DenseIndexer::new(
                pool.clone(),
                config.tenant_id,
                embedding.space.clone(),
                embedder.clone(),
            );
            let state = indexer
                .register()
                .await
                .context("cannot register the embedding space")?;
            tracing::info!(space = %embedding.space.id, ?state, "dense channel on");
            tokio::spawn(indexing::dense(indexer));
            Some(Arc::new(QueryCache::new(embedder, QUERY_CACHE)) as Arc<dyn Embedder>)
        }
        None => {
            tracing::warn!("OPENROUTER_API_KEY is not set: dense channel off, search is by words only");
            None
        }
    };

    let state = Arc::new(AppState::new(
        pool,
        config.tenant_id,
        config.owner_key.clone(),
        &config.public_url,
        embedder,
    ));
    let router = routes::router(state, config.allowed_hosts.clone());

    let listener = tokio::net::TcpListener::bind(&config.bind)
        .await
        .with_context(|| format!("cannot bind {}", config.bind))?;
    tracing::info!("orbit listening on {} as {}", config.bind, config.public_url);
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            tokio::signal::ctrl_c().await.ok();
        })
        .await?;
    Ok(())
}
