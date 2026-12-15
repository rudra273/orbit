//! Who is calling.
//!
//! - **REST** (`/v1`) answers to the owner key only: the owner, the CLI and capture hooks.
//! - **MCP** (`/mcp`) answers to a client's access token (or static token) bound to this
//!   resource, never the owner key. A missing or bad token gets `401` with the challenge MCP
//!   clients use to find the authorization server (RFC 9728 §5.1). A `tools/call` the grant's
//!   scopes do not cover gets `403 insufficient_scope`, naming every scope the call needs at
//!   once (MCP 2026-07-28, scope challenge handling).
//!
//! The authenticated [`Principal`] is put in the request's extensions for handlers.

use crate::{AppState, mcp, writes};
use axum::{
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use orbit_auth::{AuthError, Principal, Scope, Scopes, token::constant_time_eq};
use std::sync::Arc;

/// The largest MCP request read to check its scopes; extraction submissions are the biggest.
const MCP_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// REST: the owner key.
pub async fn require_owner(State(state): State<Arc<AppState>>, mut request: Request, next: Next) -> Response {
    if constant_time_eq(bearer(&request).as_bytes(), state.owner_key.as_bytes()) {
        request.extensions_mut().insert(Principal::Owner);
        next.run(request).await
    } else {
        (StatusCode::UNAUTHORIZED, "missing or wrong owner key").into_response()
    }
}

/// MCP: a client token under an active grant, with the scopes the call needs.
pub async fn require_client(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let endpoint = state.endpoint(request.headers());
    let presented = bearer(&request).to_string();
    if presented.is_empty() {
        return challenge(&endpoint, StatusCode::UNAUTHORIZED, None, &Scopes::all());
    }
    let principal = match state.auth.authenticate(&presented, &endpoint.resource).await {
        Ok(p) => p,
        Err(AuthError::Database(e)) => {
            tracing::error!(error = %e, "token lookup failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response();
        }
        Err(e) => {
            return challenge(
                &endpoint,
                StatusCode::UNAUTHORIZED,
                Some(("invalid_token", e.to_string())),
                &Scopes::all(),
            );
        }
    };

    // Read the body once to see which tool is called, then hand it on unchanged.
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, MCP_BODY_LIMIT).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "request too large").into_response();
    };
    let needed = mcp::required_scopes(&bytes);
    if needed.iter().any(|s| !principal.allows(s)) {
        let missing = Scopes::new(needed.iter().filter(|s| !principal.allows(*s)));
        return challenge(
            &endpoint,
            StatusCode::FORBIDDEN,
            Some((
                "insufficient_scope",
                format!("this call needs {missing}, which the grant does not include"),
            )),
            &needed,
        );
    }
    let _permit = if [Scope::Write, Scope::Correct, Scope::Learn]
        .into_iter()
        .any(|scope| needed.contains(scope))
    {
        let Some(permit) = state.writes.enter().await else {
            return writes::rejected();
        };
        Some(permit)
    } else {
        None
    };
    let mut request = Request::from_parts(parts, Body::from(bytes));
    request.extensions_mut().insert(principal);
    next.run(request).await
}

/// A `WWW-Authenticate: Bearer` challenge pointing at the resource metadata.
fn challenge(
    endpoint: &crate::oauth::Endpoint,
    status: StatusCode,
    error: Option<(&str, String)>,
    scopes: &Scopes,
) -> Response {
    let mut value = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"{}\"",
        endpoint.issuer, scopes
    );
    if let Some((code, description)) = &error {
        value.push_str(&format!(
            ", error=\"{code}\", error_description=\"{}\"",
            description.replace(['"', '\\'], "'")
        ));
    }
    let mut response = (
        status,
        error.map(|(_, d)| d).unwrap_or_else(|| "authorization required".into()),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&value) {
        response.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    response
}

fn bearer(request: &Request) -> &str {
    request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
}

/// The scopes a principal needs for one tool, for handlers' own check.
pub fn allowed(principal: &Principal, needs: &[Scope]) -> Result<(), String> {
    match needs.iter().find(|s| !principal.allows(**s)) {
        None => Ok(()),
        Some(s) => Err(format!("this client's grant does not include {s}")),
    }
}
