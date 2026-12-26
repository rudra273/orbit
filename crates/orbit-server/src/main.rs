//! `orbit-server`: runs the engine for one brain.

use anyhow::Context;
use orbit_embed::{Embedder, OpenRouter, QueryCache, Space, gemma2};
use orbit_index::RawIndexer;
use orbit_ledger::MIGRATOR;
use orbit_server::{
    AppState, config,
    embeddings::{EmbeddingChoice, EmbeddingSettings},
    indexing, routes,
};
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

    let embeddings = Arc::new(
        EmbeddingSettings::load(pool.clone(), config.tenant_id, embedding_choices(&config)?)
            .await
            .context("could not load embedding settings")?,
    );
    let mut state = AppState::new(
        pool.clone(),
        config.tenant_id,
        config.owner_key.clone(),
        &config.public_url,
        Some(embeddings.clone()),
    );
    state.agents.configure(config.tenant_id)?;
    if let Some(path) = std::env::var_os("ORBIT_MAC_TOKEN_FILE") {
        let key = std::fs::read_to_string(path).context("reading ORBIT_MAC_TOKEN_FILE")?;
        state.mac.configure(key.trim())?;
    }
    if let Ok(model) = std::env::var("ORBIT_CHAT_MODEL") {
        state.chat.set_model(&model)?;
    }
    if let Some(hosted) = &config.embedding {
        state.chat.configure_openrouter(
            &hosted.openrouter_key,
            &std::env::var("ORBIT_OPENROUTER_CHAT_MODEL").unwrap_or_default(),
        );
    }
    state.embeddings = Some(embeddings.clone());

    let listener = tokio::net::TcpListener::bind(&config.bind)
        .await
        .with_context(|| format!("cannot bind {}", config.bind))?;
    let local_addr = listener.local_addr()?;
    state.ui.local_port = local_addr.port();
    state.tailscale.configure_loopback(local_addr);
    if let Some(home) = std::env::var_os("HOME") {
        state.settled.configure(
            std::path::Path::new(&home)
                .join(".config/orbit")
                .join(format!("setup-{}.json", config.tenant_id)),
        );
    }
    let mut allowed_hosts = config.allowed_hosts;
    // Tailscale may still be starting, so the host saved with the choice is accepted as well.
    if local_addr.ip().is_loopback()
        && let Some(home) = std::env::var_os("HOME")
        && let Some(host) = state.tailscale.configure(
            std::path::Path::new(&home)
                .join(".config/orbit")
                .join(format!("mobile-{}.json", config.tenant_id)),
        )
        && !allowed_hosts.contains(&host)
    {
        allowed_hosts.push(host);
    }
    if local_addr.ip().is_loopback()
        && let Some(ts_host) = orbit_server::tailscale::detect_tailnet_host().await
        && !allowed_hosts.iter().any(|h| h == &ts_host)
    {
        allowed_hosts.push(ts_host);
    }
    if std::env::var("ORBIT_LOCAL_MCP").as_deref() == Ok("1") {
        state.enable_local_mcp(local_addr)?;
    }
    let setup_origin = if std::env::var("ORBIT_LOCAL_MCP").as_deref() == Ok("1") {
        format!("http://{local_addr}")
    } else {
        state.issuer.clone()
    };
    state.ui_setup = orbit_server::ui::clients::LocalSetup::from_env(&setup_origin, local_addr);
    state.backup = Some(orbit_server::backup::Backup::new(config.database_url, config.tenant_id));
    state.writes.load().await.context("could not load write pause")?;
    let auth = state.auth.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            if let Err(error) = auth.cleanup_incomplete().await {
                tracing::warn!(%error, "could not clean up incomplete OAuth approvals");
            }
        }
    });
    tokio::spawn(indexing::raw(
        RawIndexer::new(pool.clone(), config.tenant_id),
        state.writes.clone(),
    ));
    tokio::spawn(indexing::settle(state.memory.clone(), state.writes.clone()));
    tokio::spawn(indexing::episodes(state.memory.clone(), state.writes.clone()));
    tokio::spawn(indexing::dense(
        pool,
        config.tenant_id,
        state.writes.clone(),
        embeddings,
    ));
    let state = Arc::new(state);
    orbit_server::ui::activity::restore(&state);
    // With an HTTPS public URL, something else provides the tunnel.
    if !state.issuer.starts_with("https://") {
        let state = state.clone();
        tokio::spawn(async move { state.tailscale.keep().await });
    }
    let router = routes::router(state.clone(), allowed_hosts);
    tracing::info!("orbit listening on {} as {}", config.bind, config.public_url);
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    state.tailscale.stop().await;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.ok();
    }
}

fn embedding_choices(config: &config::Config) -> anyhow::Result<Vec<EmbeddingChoice>> {
    let mut choices = Vec::new();
    if let Some(dir) = &config.gemma_dir {
        match gemma2::LocalGemma::from_directory(dir.clone()) {
            Ok(model) => {
                let provider = Arc::new(QueryCache::new(Arc::new(model), QUERY_CACHE));
                for dims in gemma2::DIMENSIONS {
                    choices.push(EmbeddingChoice {
                        space: gemma2::space(*dims),
                        provider: provider.clone(),
                    });
                }
            }
            Err(error) => tracing::warn!(%error, "Gemma is unavailable"),
        }
    }
    if let Some(hosted) = &config.embedding {
        let configured = OpenRouter::new(hosted.openrouter_key.clone(), hosted.providers.clone())?;
        let configured = Arc::new(QueryCache::new(Arc::new(configured), QUERY_CACHE));
        choices.push(EmbeddingChoice {
            space: hosted.space.clone(),
            provider: configured.clone(),
        });
        for (model, dimensions) in [
            ("qwen/qwen3-embedding-4b", [2560, 2048, 1024]),
            ("qwen/qwen3-embedding-8b", [4096, 2048, 1024]),
        ] {
            let provider: Arc<dyn Embedder> = if hosted.space.model == model {
                configured.clone()
            } else {
                Arc::new(QueryCache::new(
                    Arc::new(OpenRouter::new(hosted.openrouter_key.clone(), Vec::new())?),
                    QUERY_CACHE,
                ))
            };
            for dims in dimensions {
                let space = Space::hosted(model, dims);
                if space.id != hosted.space.id {
                    choices.push(EmbeddingChoice {
                        space,
                        provider: provider.clone(),
                    });
                }
            }
        }
    }
    Ok(choices)
}
