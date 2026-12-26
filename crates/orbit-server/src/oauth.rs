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
        .route("/ui/oauth/authorize", get(authorize).post(decide))
        .route(
            "/oauth/register",
            post(register).layer(axum::extract::DefaultBodyLimit::max(16384)),
        )
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
}

/// Mobile mode serves two distinct audiences. Only advertise the exact
/// loopback listener on direct requests. Never construct URLs from Host.
pub(crate) struct Endpoint {
    pub issuer: String,
    pub resource: String,
}

impl AppState {
    pub fn enable_local_mcp(&mut self, listener: std::net::SocketAddr) -> anyhow::Result<()> {
        anyhow::ensure!(
            listener.ip().is_loopback() && self.issuer.starts_with("https://"),
            "Local MCP requires a loopback listener and HTTPS public URL"
        );
        let issuer = format!("http://{listener}");
        self.local_mcp = Some(Endpoint {
            resource: format!("{issuer}/mcp"),
            issuer,
        });
        Ok(())
    }
    pub(crate) fn endpoint(&self, h: &HeaderMap) -> Endpoint {
        if let Some(local) = &self.local_mcp
            && crate::ui::security::local(h)
            && h.get(header::HOST).and_then(|v| v.to_str().ok()) == local.issuer.strip_prefix("http://")
        {
            return Endpoint {
                issuer: local.issuer.clone(),
                resource: local.resource.clone(),
            };
        }
        if let Some(https_issuer) = self.tailscale.active_origin() {
            if let Some(addr) = self.tailscale.loopback_addr()
                && crate::ui::security::local(h)
                && h.get(header::HOST).and_then(|v| v.to_str().ok()) == Some(addr.to_string().as_str())
            {
                let issuer = format!("http://{addr}");
                return Endpoint {
                    resource: format!("{issuer}/mcp"),
                    issuer,
                };
            }
            return Endpoint {
                resource: format!("{https_issuer}/mcp"),
                issuer: https_issuer,
            };
        }
        Endpoint {
            issuer: self.issuer.clone(),
            resource: self.resource.clone(),
        }
    }
}

async fn resource_metadata(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<serde_json::Value> {
    let endpoint = state.endpoint(&headers);
    Json(json!({
        "resource": endpoint.resource,
        "authorization_servers": [endpoint.issuer],
        "scopes_supported": Scopes::all().to_strings(),
        "bearer_methods_supported": ["header"],
        "resource_name": "Orbit",
    }))
}

async fn server_metadata(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<serde_json::Value> {
    let i = state.endpoint(&headers).issuer;
    Json(json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/ui/oauth/authorize"),
        "registration_endpoint": format!("{i}/oauth/register"),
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

#[derive(Deserialize)]
struct Registration {
    client_name: Option<String>,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
}

async fn register(State(state): State<Arc<AppState>>, Json(r): Json<Registration>) -> Response {
    let invalid = |error: &str| (StatusCode::BAD_REQUEST, no_store(), Json(json!({"error":error}))).into_response();
    let name = r.client_name.as_deref().unwrap_or("MCP client").trim();
    if name.is_empty()
        || name.len() > 128
        || name.chars().any(char::is_control)
        || r.token_endpoint_auth_method.as_deref().is_some_and(|m| m != "none")
        || r.grant_types.as_ref().is_some_and(|g| {
            !g.iter().any(|t| t == "authorization_code")
                || g.iter()
                    .any(|t| !matches!(t.as_str(), "authorization_code" | "refresh_token"))
        })
        || r.response_types.as_ref().is_some_and(|t| t.as_slice() != ["code"])
    {
        return invalid("invalid_client_metadata");
    }
    if r.redirect_uris.len() > 8
        || r.redirect_uris.iter().any(|uri| {
            uri.len() > 2048
                || reqwest::Url::parse(uri).map_or(true, |u| {
                    !u.username().is_empty() || u.password().is_some() || u.as_str() != uri
                })
        })
        || orbit_auth::client::validate_redirect_uris(&r.redirect_uris).is_err()
    {
        return invalid("invalid_redirect_uri");
    }
    match state.auth.register_public(name,&r.redirect_uris).await {
        Ok(Some(id)) => (StatusCode::CREATED, no_store(), Json(json!({
            "client_id":id, "client_name":name, "redirect_uris":r.redirect_uris,
            "token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],"response_types":["code"]
        }))).into_response(),
        Ok(None) => (StatusCode::TOO_MANY_REQUESTS,Json(json!({"error":"temporarily_unavailable"}))).into_response(),
        Err(e) => oauth_error(&e),
    }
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

async fn validate(
    state: &AppState,
    endpoint: &Endpoint,
    request: &AuthorizeRequest,
) -> Result<(Client, Scopes), Refusal> {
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
        .is_some_and(|r| r.trim_end_matches('/') != endpoint.resource)
    {
        return Err(Refusal::Redirect(
            "invalid_target",
            format!("resource must be {}", endpoint.resource),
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

async fn authorize(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(request): Query<AuthorizeRequest>,
) -> Response {
    let endpoint = state.endpoint(&headers);
    let (client, scopes) = match validate(&state, &endpoint, &request).await {
        Ok(ok) => ok,
        Err(refusal) => return refuse(&endpoint, &request, refusal),
    };
    let v = Validated {
        request,
        client,
        scopes,
    };
    let Some((_, session)) = crate::ui::signed_in(&state, &headers).await else {
        return consent::page(&v, &[], None, None, crate::ui::security::local(&headers));
    };
    match state.memory.projects().await {
        Ok(projects) => consent::page(&v, &projects, Some(&session.csrf), None, false),
        Err(e) => internal_page(&e),
    }
}

/// The owner's answer from the consent page. Everything is validated again: hidden fields are
/// the browser's, not ours.
async fn decide(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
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
    let endpoint = state.endpoint(&headers);
    let v = match validate(&state, &endpoint, &request).await {
        Ok((client, scopes)) => Validated {
            request,
            client,
            scopes,
        },
        Err(refusal) => return refuse(&endpoint, &request, refusal),
    };
    let key = one("owner_key").unwrap_or_default();
    let session = crate::ui::signed_in(&state, &headers).await.map(|(_, s)| s);
    let authorized = session
        .as_ref()
        .is_some_and(|s| s.csrf_ok(&one("csrf").unwrap_or_default()));
    if !authorized && !crate::ui::security::recovery(&state, &headers, &key) {
        let mut page = consent::page(
            &v,
            &[],
            None,
            Some("Sign in to continue."),
            crate::ui::security::local(&headers),
        );
        *page.status_mut() = StatusCode::FORBIDDEN;
        return page;
    }
    if one("decision").as_deref() == Some("login") {
        if !crate::ui::security::recovery(&state, &headers, &key) {
            return crate::ui::security::verify();
        }
        // Only carry authorization parameters across sign-in. The key and
        // any permission choices must never appear in the redirect URL.
        let next = {
            let mut query = form_urlencoded::Serializer::new(String::new());
            for name in [
                "response_type",
                "client_id",
                "redirect_uri",
                "code_challenge",
                "code_challenge_method",
                "state",
                "scope",
                "resource",
            ] {
                if let Some(value) = one(name) {
                    query.append_pair(name, &value);
                }
            }
            format!("/ui/oauth/authorize?{}", query.finish())
        };
        return crate::ui::security::start(
            &state,
            &headers,
            false,
            "Owner key",
            None,
            Redirect::to(&next).into_response(),
        )
        .await;
    }
    if one("decision").as_deref() != Some("approve") {
        return redirect(&endpoint, &v.request, &[("error", "access_denied")]);
    }

    if authorized && session.as_ref().is_some_and(|s| !s.fresh) {
        return crate::ui::security::verify();
    }
    let projects = match state.memory.projects().await {
        Ok(p) => p,
        Err(e) => return internal_page(&e),
    };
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
            session.as_ref().map(|s| s.csrf.as_str()),
            Some("Choose at least one project, all projects, or general memory."),
            false,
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
        scopes: Scopes::new(
            profile
                .scopes()
                .iter()
                .chain(one("activity").map(|_| orbit_auth::Scope::Activity)),
        )
        .intersect(&v.scopes),
        projects: if all_projects { None } else { Some(chosen) },
        include_general: one("include_general").is_some(),
        ceiling: one("ceiling")
            .and_then(|c| parse_sensitivity(&c))
            .unwrap_or(profile.default_ceiling()),
        expires_at: Utc::now() + Duration::days(days),
    };
    if spec.scopes.is_empty() {
        return redirect(&endpoint, &v.request, &[("error", "invalid_scope")]);
    }
    let issued = async {
        let grant = state
            .auth
            .create_with_request(&v.client.client_id, &spec, Some(&v.scopes))
            .await?;
        state
            .auth
            .issue_code(
                grant.grant_id,
                &endpoint.resource,
                &v.request.redirect_uri,
                &v.request.code_challenge,
            )
            .await
    }
    .await;
    match issued {
        Ok(code) => redirect(&endpoint, &v.request, &[("code", &code)]),
        Err(e) => {
            tracing::error!(error = %e, "issuing a grant failed");
            redirect(&endpoint, &v.request, &[("error", "server_error")])
        }
    }
}

fn refuse(state: &Endpoint, request: &AuthorizeRequest, refusal: Refusal) -> Response {
    match refusal {
        Refusal::Page(message) => consent::error_page(&message),
        Refusal::Redirect(code, description) => {
            redirect(state, request, &[("error", code), ("error_description", &description)])
        }
    }
}

/// Back to the client's redirect URI with `state` and `iss` (RFC 9207).
fn redirect(state: &Endpoint, request: &AuthorizeRequest, params: &[(&str, &str)]) -> Response {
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

async fn token(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let form: HashMap<String, String> = form_urlencoded::parse(&body).into_owned().collect();
    let get = |k: &str| form.get(k).map(String::as_str);
    let endpoint = state.endpoint(&headers);
    if get("resource").is_some_and(|r| r.trim_end_matches('/') != endpoint.resource) {
        return oauth_error(&AuthError::InvalidTarget("resource must match this endpoint".into()));
    }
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
                    resource: &endpoint.resource,
                })
                .await
        }
        Some("refresh_token") => {
            let (Some(refresh), Some(client_id)) = (get("refresh_token"), get("client_id")) else {
                return oauth_error(&AuthError::InvalidRequest(
                    "refresh_token and client_id are required".into(),
                ));
            };
            state.auth.refresh(refresh, client_id, Some(&endpoint.resource)).await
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
