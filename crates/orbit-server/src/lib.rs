//! The Orbit engine: one brain per deployment, over REST and MCP.
//!
//! - [`routes`]: the router. REST under `/v1` answers to the owner key; `/mcp` answers to
//!   OAuth access tokens (or static tokens) issued under a grant.
//! - [`oauth`] and [`consent`]: the authorization server — metadata, the consent page, the
//!   token and revocation endpoints ([10 §6](../../../docs/architecture/10-interop-mcp-apis.md#6-authorization)).
//! - [`auth`]: the middleware that authenticates each request and enforces scopes on MCP calls.
//! - [`grants_api`]: the owner's REST interface to grants and clients.
//! - [`mcp`]: the MCP tools, each run under the caller's grant.
//! - [`ui`]: the owner's pages — browse, correct, review — signed in with the owner key.

pub mod auth;
pub mod backup;
pub mod chat;
pub mod config;
pub mod consent;
pub mod embeddings;
pub mod grants_api;
pub mod indexing;
pub mod mcp;
pub mod oauth;
pub mod routes;
pub mod tailscale;
pub mod ui;
pub mod writes;

use orbit_auth::AuthStore;
use orbit_embed::Embedder;
use orbit_ledger::Ledger;
use orbit_recall::Recall;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Everything request handlers share.
pub struct AppState {
    pub ledger: Ledger,
    pub chat: chat::Chat,
    /// The owner's view; handlers derive a client's with `with_access`.
    pub recall: Recall,
    pub memory: orbit_memory::Memory,
    pub auth: AuthStore,
    /// The owner key (`ORBIT_TOKEN`).
    pub owner_key: String,
    /// The OAuth issuer: this server's public origin.
    pub issuer: String,
    /// The MCP resource tokens are bound to (RFC 8707): `<issuer>/mcp`.
    pub resource: String,
    local_mcp: Option<oauth::Endpoint>,
    /// The owner's signed-in UI sessions.
    pub ui: ui::security::Owner,
    pub agents: ui::agents::Agents,
    pub live: ui::live::Live,
    pub mac: ui::mac::Mac,
    /// First steps the owner finished or skipped.
    pub settled: ui::first_run::Settled,
    pub tailscale: tailscale::MobileAccess,
    pub ui_setup: Option<ui::clients::LocalSetup>,
    pub backup: Option<backup::Backup>,
    pub embeddings: Option<Arc<embeddings::EmbeddingSettings>>,
    pub writes: Arc<writes::WriteGate>,
}

impl AppState {
    pub fn new(
        pool: PgPool,
        tenant: Uuid,
        owner_key: String,
        public_url: &str,
        embedder: Option<Arc<dyn Embedder>>,
    ) -> Self {
        let issuer = public_url.trim_end_matches('/').to_string();
        Self {
            chat: chat::Chat::new(pool.clone(), tenant),
            ledger: Ledger::new(pool.clone(), tenant),
            writes: Arc::new(writes::WriteGate::new(pool.clone(), tenant)),
            backup: None,
            embeddings: None,
            memory: orbit_memory::Memory::new(pool.clone(), tenant),
            auth: AuthStore::new(pool.clone(), tenant),
            recall: Recall::new(pool.clone(), tenant, embedder),
            owner_key,
            local_mcp: None,
            resource: format!("{issuer}/mcp"),
            issuer,
            ui: ui::security::Owner::new(pool, tenant),
            agents: Default::default(),
            live: Default::default(),
            mac: Default::default(),
            settled: Default::default(),
            tailscale: Default::default(),
            ui_setup: None,
        }
    }

    /// The current public origin: the live UI-managed Tailscale HTTPS origin if active,
    /// otherwise the startup-configured `issuer`.
    pub fn active_issuer(&self) -> String {
        self.tailscale.active_origin().unwrap_or_else(|| self.issuer.clone())
    }

    /// The MCP resource URI for [`Self::active_issuer`].
    pub fn active_resource(&self) -> String {
        format!("{}/mcp", self.active_issuer())
    }

    /// Whether Orbit currently has an active HTTPS origin (either external or UI-managed).
    pub fn has_https(&self) -> bool {
        self.active_issuer().starts_with("https://")
    }

    pub fn mobile_status(&self) -> tailscale::Status {
        self.tailscale.status(&self.issuer)
    }
}
