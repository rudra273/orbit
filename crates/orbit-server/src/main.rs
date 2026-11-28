//! `orbit-server`: runs the engine for one brain.

use anyhow::Context;
use orbit_embed::{Embedder, OpenRouter, QueryCache};
use orbit_index::{DenseIndexer, RawIndexer};
use orbit_ledger::MIGRATOR;
use orbit_server::{AppState, config, indexing, routes};
use std::{net::SocketAddr, sync::Arc};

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

    let (embedder, dense): (Option<Arc<dyn Embedder>>, _) = match &config.embedding {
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
            (Some(Arc::new(QueryCache::new(embedder, QUERY_CACHE))), Some(indexer))
        }
        None => {
            tracing::warn!("OPENROUTER_API_KEY is not set: dense channel off, search is by words only");
            (None, None)
        }
    };

    let mut state = AppState::new(
        pool.clone(),
        config.tenant_id,
        config.owner_key.clone(),
        &config.public_url,
        embedder,
    );

    let listener = tokio::net::TcpListener::bind(&config.bind)
        .await
        .with_context(|| format!("cannot bind {}", config.bind))?;
    state.ui_setup = orbit_server::ui::clients::LocalSetup::from_env(&state.issuer, listener.local_addr()?);
    state.backup = Some(orbit_server::backup::Backup::new(config.database_url, config.tenant_id));
    state.writes.load().await.context("could not load write pause")?;
    tokio::spawn(indexing::raw(
        RawIndexer::new(pool, config.tenant_id),
        state.writes.clone(),
    ));
    tokio::spawn(indexing::settle(state.memory.clone(), state.writes.clone()));
    tokio::spawn(indexing::episodes(state.memory.clone(), state.writes.clone()));
    if let Some(indexer) = dense {
        tokio::spawn(indexing::dense(indexer, state.writes.clone()));
    }
    let router = routes::router(Arc::new(state), config.allowed_hosts);
    tracing::info!("orbit listening on {} as {}", config.bind, config.public_url);
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async {
            tokio::signal::ctrl_c().await.ok();
        })
        .await?;
    Ok(())
}
