//! Configuration, from environment variables.

use anyhow::Context;
use orbit_embed::Space;
use std::{env, path::PathBuf};
use uuid::Uuid;

pub struct Config {
    pub database_url: String,
    /// The one brain this deployment holds.
    pub tenant_id: Uuid,
    /// The owner key (`ORBIT_TOKEN`): REST, the CLI and hooks, and approving grants on the
    /// consent page. MCP clients use OAuth or a static token instead.
    pub owner_key: String,
    pub bind: String,
    /// Where clients reach this server, as an origin (`https://orbit.example.com`): the OAuth
    /// issuer, and the MCP resource `<public_url>/mcp` tokens are bound to.
    pub public_url: String,
    /// Host names MCP requests may be addressed to (DNS-rebinding protection).
    pub allowed_hosts: Vec<String>,
    /// The dense channel; `None` without an embedding provider key.
    pub embedding: Option<Embedding>,
    pub gemma_dir: Option<PathBuf>,
}

/// Which embedding space to build and search, and the key for its provider.
pub struct Embedding {
    pub openrouter_key: String,
    /// OpenRouter provider slugs: documents use the first that is up, queries race them all.
    pub providers: Vec<String>,
    pub space: Space,
}

const DEFAULT_EMBED_MODEL: &str = "qwen/qwen3-embedding-8b";
const DEFAULT_EMBED_DIMS: usize = 4096;
/// The two fastest providers of Qwen3-Embedding-8B on OpenRouter when measured (2026-11-13).
const DEFAULT_EMBED_PROVIDERS: &str = "deepinfra,nebius";

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let token = env::var("ORBIT_TOKEN").context("ORBIT_TOKEN is not set")?;
        anyhow::ensure!(token.len() >= 32, "ORBIT_TOKEN must be at least 32 characters");
        let bind = env::var("ORBIT_BIND").unwrap_or_else(|_| "127.0.0.1:8787".to_string());
        Ok(Self {
            database_url: env::var("DATABASE_URL").context("DATABASE_URL is not set")?,
            tenant_id: env::var("ORBIT_TENANT_ID")
                .context("ORBIT_TENANT_ID is not set")?
                .parse()
                .context("ORBIT_TENANT_ID is not a UUID")?,
            owner_key: token,
            public_url: public_url(&bind)?,
            bind,
            allowed_hosts: env::var("ORBIT_ALLOWED_HOSTS")
                .unwrap_or_else(|_| "localhost,127.0.0.1,::1".to_string())
                .split(',')
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
                .collect(),
            embedding: embedding()?,
            gemma_dir: env::var_os("ORBIT_GEMMA_DIR").map(PathBuf::from).or_else(|| {
                let dir = PathBuf::from("models/embeddinggemma-2");
                dir.is_dir().then_some(dir)
            }),
        })
    }
}

/// `ORBIT_PUBLIC_URL`, or `http://<bind>` for local use. It must be an origin: the OAuth metadata
/// lives at its root (RFC 8414 §3 puts a path issuer's metadata elsewhere).
fn public_url(bind: &str) -> anyhow::Result<String> {
    let url = env::var("ORBIT_PUBLIC_URL").unwrap_or_else(|_| format!("http://{bind}"));
    let url = url.trim_end_matches('/').to_string();
    let parsed = reqwest::Url::parse(&url).context("ORBIT_PUBLIC_URL is not a URL")?;
    anyhow::ensure!(
        parsed.path() == "/" && parsed.query().is_none() && matches!(parsed.scheme(), "http" | "https"),
        "ORBIT_PUBLIC_URL must be an http(s) origin with no path, such as https://orbit.example.com"
    );
    if parsed.scheme() == "http" && !matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
        tracing::warn!("ORBIT_PUBLIC_URL is not https: OAuth requires TLS beyond localhost");
    }
    Ok(url)
}

/// `OPENROUTER_API_KEY` turns the dense channel on. `ORBIT_EMBED_MODEL` and `ORBIT_EMBED_DIMS` pick
/// the space; changing either builds a new space in the background (see orbit-index `dense`).
/// `ORBIT_EMBED_PROVIDERS` lists OpenRouter providers; empty lets OpenRouter choose.
fn embedding() -> anyhow::Result<Option<Embedding>> {
    let Some(key) = env::var("OPENROUTER_API_KEY").ok().filter(|k| !k.trim().is_empty()) else {
        return Ok(None);
    };
    let model = env::var("ORBIT_EMBED_MODEL").unwrap_or_else(|_| DEFAULT_EMBED_MODEL.to_string());
    let dims = match env::var("ORBIT_EMBED_DIMS") {
        Ok(d) => d.parse().context("ORBIT_EMBED_DIMS is not a number")?,
        Err(_) => DEFAULT_EMBED_DIMS,
    };
    anyhow::ensure!(
        (1..=16_000).contains(&dims),
        "ORBIT_EMBED_DIMS must be between 1 and 16000"
    );
    let providers = env::var("ORBIT_EMBED_PROVIDERS")
        .unwrap_or_else(|_| DEFAULT_EMBED_PROVIDERS.to_string())
        .split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    Ok(Some(Embedding {
        openrouter_key: key.trim().to_string(),
        providers,
        space: Space::hosted(&model, dims),
    }))
}
