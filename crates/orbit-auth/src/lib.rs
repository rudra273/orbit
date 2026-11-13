//! Who is calling, and what they may see: OAuth 2.1 and grants for Orbit
//! ([10 §6](../../../docs/architecture/10-interop-mcp-apis.md#6-authorization),
//! [11 §4](../../../docs/architecture/11-security-privacy.md#4-access-control)).
//!
//! Orbit is both the MCP resource server and its own authorization server. This crate holds
//! everything about that except HTTP:
//!
//! - [`scope`]: OAuth scopes, which gate tools.
//! - [`grant`]: what the owner allowed one client — scopes, projects, a sensitivity ceiling and
//!   an expiry — and the [`Mask`](orbit_core::Mask) it compiles to, which gates data.
//! - [`client`]: client registration — Client ID Metadata Documents, validated and fetched with
//!   SSRF guards, or clients the owner registers by hand.
//! - [`token`]: opaque credentials (only their hashes are stored) and PKCE.
//! - [`store`]: [`AuthStore`], the database side: grants, codes, token exchange with rotating
//!   refresh tokens, revocation, authentication of bearer tokens, and the audit log.
//! - [`principal`]: [`Principal`], what a request authenticated as.
//!
//! The server (`orbit-server`) turns these into the OAuth endpoints, the consent page and the
//! middleware in front of MCP and REST.

pub mod client;
pub mod grant;
pub mod principal;
pub mod scope;
pub mod store;
pub mod token;

pub use client::{Client, ClientKind, ClientMetadata};
pub use grant::{Grant, GrantSpec, Profile};
pub use principal::Principal;
pub use scope::{Scope, Scopes};
pub use store::{AuthStore, CodeExchange, Lifetimes, TokenPair};

/// Failures, by the OAuth error code a client should see ([RFC 6749 §5.2], RFC 6750 §3.1).
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("{0}")]
    InvalidRequest(String),
    #[error("{0}")]
    InvalidClient(String),
    #[error("{0}")]
    InvalidGrant(String),
    #[error("{0}")]
    InvalidScope(String),
    /// The `resource` is not this server (RFC 8707).
    #[error("{0}")]
    InvalidTarget(String),
    /// A bearer token that is unknown, expired, revoked or for another resource.
    #[error("{0}")]
    InvalidToken(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl AuthError {
    /// The `error` value of an OAuth error response.
    pub fn code(&self) -> &'static str {
        match self {
            AuthError::InvalidRequest(_) => "invalid_request",
            AuthError::InvalidClient(_) => "invalid_client",
            AuthError::InvalidGrant(_) => "invalid_grant",
            AuthError::InvalidScope(_) => "invalid_scope",
            AuthError::InvalidTarget(_) => "invalid_target",
            AuthError::InvalidToken(_) => "invalid_token",
            AuthError::Database(_) => "server_error",
        }
    }
}
