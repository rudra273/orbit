//! The authorization server's endpoints (OAuth 2.1 as profiled by MCP 2026-07-28).
//!
//! | Path | |
//! |---|---|
//! | `GET /.well-known/oauth-protected-resource[/mcp]` | Protected Resource Metadata (RFC 9728) |
//! | `GET /.well-known/oauth-authorization-server` | Authorization Server Metadata (RFC 8414) |
//! | `GET /oauth/authorize` | Validates the request and shows the consent page |
//! | `POST /oauth/authorize` | The owner's decision: a grant and a code, or `access_denied` |
//! | `POST /oauth/token` | `authorization_code` (PKCE S256) and `refresh_token` (rotating) |
//! | `POST /oauth/revoke` | Token revocation (RFC 7009) |
//!
//! Public clients only (`token_endpoint_auth_method: none`); `resource` must name this server's
//! MCP endpoint (RFC 8707); responses carry `iss` (RFC 9207). Errors that make the redirect
//! untrustworthy — unknown client, unregistered redirect URI — are shown on the page and never
//! redirected.

use crate::{AppState, consent};
use axum::{
    Json, Router,
    extract::{Query, RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use chrono::{Duration, Utc};
use orbit_auth::{
    AuthError, Client, CodeExchange, GrantSpec, Profile, Scopes,
    client::{METADATA_TTL, fetch_metadata, is_metadata_url},
    store::parse_sensitivity,
    token::constant_time_eq,
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

/// The longest grant the consent page offers.
const MAX_GRANT_DAYS: i64 = 365;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/oauth/authorize", get(authorize).post(decide))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
}

/// Where MCP clients find this resource's metadata.
pub fn resource_metadata_url(state: &AppState) -> String {
    format!("{}/.well-known/oauth-protected-resource/mcp", state.issuer)
}

async fn resource_metadata(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({
        "resource": state.resource,
        "authorization_servers": [state.issuer],
        "scopes_supported": Scopes::all().to_strings(),
        "bearer_methods_supported": ["header"],
        "resource_name": "Orbit",
    }))
}

async fn server_metadata(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let i = &state.issuer;
    Json(json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/oauth/authorize"),
        "token_endpoint": format!("{i}/oauth/token"),
        "revocation_endpoint": format!("{i}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": Scopes::all().to_strings(),
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
    }))
}

/// The authorization request's parameters (RFC 6749 §4.1.1, RFC 7636, RFC 8707).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AuthorizeRequest {
    #[serde(default)]
    pub response_type: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub redirect_uri: String,
    #[serde(default)]
    pub code_challenge: String,
    #[serde(default)]
    pub code_challenge_method: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub resource: Option<String>,
}

/// A request that passed every check: its client and the scopes it may be granted.
pub struct Validated {
    pub request: AuthorizeRequest,
    pub client: Client,
    pub scopes: Scopes,
}

/// Why an authorization request failed: shown on the page, or sent back to the client.
enum Refusal {
    Page(String),
    Redirect(&'static str, String),
}

async fn validate(state: &AppState, request: &AuthorizeRequest) -> Result<(Client, Scopes), Refusal> {
    let client = find_client(state, &request.client_id).await.map_err(Refusal::Page)?;
    if request.redirect_uri.is_empty() || !client.accepts_redirect(&request.redirect_uri) {
        return Err(Refusal::Page(
            "the redirect_uri is not registered for this client".into(),
        ));
    }
    if request.response_type != "code" {
        return Err(Refusal::Redirect(
            "unsupported_response_type",
            "only response_type=code".into(),
        ));
    }
    if request.code_challenge_method != "S256" || !orbit_auth::token::valid_challenge(&request.code_challenge) {
        return Err(Refusal::Redirect(
            "invalid_request",
            "PKCE with code_challenge_method=S256 is required".into(),
        ));
    }
    if request
        .resource
        .as_deref()
        .is_some_and(|r| r.trim_end_matches('/') != state.resource)
    {
        return Err(Refusal::Redirect(
            "invalid_target",
            format!("resource must be {}", state.resource),
        ));
    }
    let scopes = match request.scope.as_deref() {
        Some(s) if !s.trim().is_empty() => Scopes::parse(s),
        _ => Scopes::all(),
    };
    if scopes.is_empty() {
        return Err(Refusal::Redirect(
            "invalid_scope",
            "no known scope was requested".into(),
        ));
    }
    Ok((client, scopes))
}

/// A registered client, or one described by a metadata document (fetched again after an hour).
async fn find_client(state: &AppState, client_id: &str) -> Result<Client, String> {
    let known = state.auth.client(client_id).await.map_err(|e| internal_text(&e))?;
    let fresh = |c: &Client| c.fetched_at.is_some_and(|t| Utc::now() - t < METADATA_TTL);
    match known {
        Some(c) if c.kind == orbit_auth::ClientKind::Registered || fresh(&c) => Ok(c),
        _ if is_metadata_url(client_id) => {
            let metadata = fetch_metadata(client_id).await.map_err(|e| e.to_string())?;
            state
                .auth
                .put_metadata_client(&metadata)
                .await
                .map_err(|e| e.to_string())
        }
        _ => Err("unknown client_id".into()),
    }
}

async fn authorize(State(state): State<Arc<AppState>>, Query(request): Query<AuthorizeRequest>) -> Response {
    let (client, scopes) = match validate(&state, &request).await {
        Ok(ok) => ok,
        Err(refusal) => return refuse(&state, &request, refusal),
    };
    match state.memory.projects().await {
        Ok(projects) => consent::page(
            &Validated {
                request,
                client,
                scopes,
            },
            &projects,
            None,
        ),
        Err(e) => internal_page(&e),
    }
}

/// The owner's answer from the consent page. Everything is validated again: hidden fields are
/// the browser's, not ours.
async fn decide(State(state): State<Arc<AppState>>, RawForm(body): RawForm) -> Response {
    let fields: Vec<(String, String)> = form_urlencoded::parse(&body).into_owned().collect();
    let one = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v.clone());
    let request = AuthorizeRequest {
        response_type: one("response_type").unwrap_or_default(),
        client_id: one("client_id").unwrap_or_default(),
        redirect_uri: one("redirect_uri").unwrap_or_default(),
        code_challenge: one("code_challenge").unwrap_or_default(),
        code_challenge_method: one("code_challenge_method").unwrap_or_default(),
        state: one("state"),
        scope: one("scope"),
        resource: one("resource"),
    };
    let v = match validate(&state, &request).await {
        Ok((client, scopes)) => Validated {
            request,
            client,
            scopes,
        },
        Err(refusal) => return refuse(&state, &request, refusal),
    };
    let projects = match state.memory.projects().await {
        Ok(p) => p,
        Err(e) => return internal_page(&e),
    };
    let key = one("owner_key").unwrap_or_default();
    if !constant_time_eq(key.as_bytes(), state.owner_key.as_bytes()) {
        let mut page = consent::page(&v, &projects, Some("That is not the owner key."));
        *page.status_mut() = StatusCode::FORBIDDEN;
        return page;
    }
    if one("decision").as_deref() != Some("approve") {
        return redirect(&state, &v.request, &[("error", "access_denied")]);
    }

    let profile = one("profile")
        .and_then(|p| Profile::parse(&p))
        .unwrap_or(Profile::ReadOnly);
    let chosen: Vec<Uuid> = fields
        .iter()
        .filter(|(f, _)| f == "project")
        .filter_map(|(_, v)| Uuid::parse_str(v).ok())
        .filter(|id| projects.iter().any(|(p, _)| p == id))
        .collect();
    let all_projects = one("all_projects").is_some();
    if !all_projects && chosen.is_empty() && one("include_general").is_none() {
        let mut page = consent::page(
            &v,
            &projects,
            Some("Choose at least one project, all projects, or general memory."),
        );
        *page.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        return page;
    }
    let days = one("days")
        .and_then(|d| d.parse::<i64>().ok())
        .unwrap_or(orbit_auth::grant::DEFAULT_GRANT_DAYS)
        .clamp(1, MAX_GRANT_DAYS);
    let spec = GrantSpec {
        profile,
        scopes: profile.scopes().intersect(&v.scopes),
        projects: if all_projects { None } else { Some(chosen) },
        include_general: one("include_general").is_some(),
        ceiling: one("ceiling")
            .and_then(|c| parse_sensitivity(&c))
            .unwrap_or(profile.default_ceiling()),
        expires_at: Utc::now() + Duration::days(days),
    };
    if spec.scopes.is_empty() {
        return redirect(&state, &v.request, &[("error", "invalid_scope")]);
    }
    let issued = async {
        let grant = state.auth.create_grant(&v.client.client_id, &spec).await?;
        state
            .auth
            .issue_code(
                grant.grant_id,
                &state.resource,
                &v.request.redirect_uri,
                &v.request.code_challenge,
            )
            .await
    }
    .await;
    match issued {
        Ok(code) => redirect(&state, &v.request, &[("code", &code)]),
        Err(e) => {
            tracing::error!(error = %e, "issuing a grant failed");
            redirect(&state, &v.request, &[("error", "server_error")])
        }
    }
}

fn refuse(state: &AppState, request: &AuthorizeRequest, refusal: Refusal) -> Response {
    match refusal {
        Refusal::Page(message) => consent::error_page(&message),
        Refusal::Redirect(code, description) => {
            redirect(state, request, &[("error", code), ("error_description", &description)])
        }
    }
}

/// Back to the client's redirect URI with `state` and `iss` (RFC 9207).
fn redirect(state: &AppState, request: &AuthorizeRequest, params: &[(&str, &str)]) -> Response {
    let Ok(mut url) = reqwest::Url::parse(&request.redirect_uri) else {
        return consent::error_page("the redirect_uri is not a URL");
    };
    {
        let mut q = url.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
        if let Some(s) = &request.state {
            q.append_pair("state", s);
        }
        q.append_pair("iss", &state.issuer);
    }
    let mut response = Redirect::to(url.as_str()).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().expect("static header"));
    response
}

async fn token(State(state): State<Arc<AppState>>, RawForm(body): RawForm) -> Response {
    let form: HashMap<String, String> = form_urlencoded::parse(&body).into_owned().collect();
    let get = |k: &str| form.get(k).map(String::as_str);
    let result = match get("grant_type") {
        Some("authorization_code") => {
            let (Some(code), Some(client_id), Some(redirect_uri), Some(verifier)) =
                (get("code"), get("client_id"), get("redirect_uri"), get("code_verifier"))
            else {
                return oauth_error(&AuthError::InvalidRequest(
                    "code, client_id, redirect_uri and code_verifier are required".into(),
                ));
            };
            state
                .auth
                .exchange_code(&CodeExchange {
                    code,
                    client_id,
                    redirect_uri,
                    code_verifier: verifier,
                    resource: get("resource")
                        .map(|r| r.trim_end_matches('/'))
                        .unwrap_or(&state.resource),
                })
                .await
        }
        Some("refresh_token") => {
            let (Some(refresh), Some(client_id)) = (get("refresh_token"), get("client_id")) else {
                return oauth_error(&AuthError::InvalidRequest(
                    "refresh_token and client_id are required".into(),
                ));
            };
            state
                .auth
                .refresh(refresh, client_id, get("resource").map(|r| r.trim_end_matches('/')))
                .await
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                no_store(),
                Json(json!({ "error": "unsupported_grant_type" })),
            )
                .into_response();
        }
    };
    match result {
        Ok(pair) => (no_store(), Json(pair)).into_response(),
        Err(e) => oauth_error(&e),
    }
}

async fn revoke(State(state): State<Arc<AppState>>, RawForm(body): RawForm) -> Response {
    let form: HashMap<String, String> = form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = form.get("token") else {
        return oauth_error(&AuthError::InvalidRequest("token is required".into()));
    };
    match state.auth.revoke_token(token).await {
        // RFC 7009 §2.2: success whether or not the token was known.
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => oauth_error(&e),
    }
}

fn no_store() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CACHE_CONTROL, "no-store".parse().expect("static header"));
    h
}

/// An OAuth error response (RFC 6749 §5.2).
fn oauth_error(error: &AuthError) -> Response {
    if let AuthError::Database(e) = error {
        tracing::error!(error = %e, "token endpoint failed");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "server_error" })),
        )
            .into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        no_store(),
        Json(json!({ "error": error.code(), "error_description": error.to_string() })),
    )
        .into_response()
}

fn internal_text(error: &dyn std::fmt::Display) -> String {
    tracing::error!(%error, "authorization failed");
    "internal error".into()
}

fn internal_page(error: &dyn std::fmt::Display) -> Response {
    consent::error_page(&internal_text(error))
}
