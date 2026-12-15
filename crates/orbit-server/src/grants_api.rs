//! The owner's REST interface to grants and clients (owner key required).
//!
//! | Method and path | |
//! |---|---|
//! | `GET /v1/grants` | Every grant, newest first, with whether it is active |
//! | `POST /v1/grants` | A grant and a static token, for a client that cannot do OAuth |
//! | `DELETE /v1/grants/{id}` | Revoke a grant and everything issued under it |
//! | `GET /v1/clients` · `POST /v1/clients` | Known clients; register one by hand |
//! | `GET /v1/projects` | Project names and ids, for choosing what a grant covers |
//!
//! The minimal UI builds on these.

use crate::AppState;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get},
};
use chrono::{DateTime, Duration, Utc};
use orbit_auth::{AuthError, Client, Grant, GrantSpec, Profile, grant::parse_grant_id, store::parse_sensitivity};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

type ApiError = (StatusCode, String);

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/grants", get(list).post(create))
        .route("/v1/grants/{id}", delete(revoke))
        .route("/v1/clients", get(clients).post(register))
        .route("/v1/projects", get(projects))
}

/// A grant as the owner sees it.
#[derive(Serialize)]
pub struct GrantView {
    pub id: String,
    pub client_id: String,
    pub profile: Profile,
    pub scopes: Vec<String>,
    /// Project names; `null` means every project.
    pub projects: Option<Vec<String>>,
    pub include_general: bool,
    pub ceiling: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub active: bool,
}

#[derive(Deserialize)]
pub struct CreateGrant {
    /// Any stable name for the client, such as `local-llama`; registered if new.
    pub client_id: String,
    pub client_name: Option<String>,
    pub profile: Profile,
    /// Project names; omit for every project.
    pub projects: Option<Vec<String>>,
    pub include_general: Option<bool>,
    pub ceiling: Option<String>,
    pub expires_in_days: Option<i64>,
}

#[derive(Serialize)]
pub struct CreatedGrant {
    pub grant: GrantView,
    /// Shown once; Orbit keeps only its hash. Send it as `Authorization: Bearer …` to `resource`.
    pub token: String,
    pub resource: String,
}

#[derive(Deserialize)]
pub struct RegisterClient {
    pub client_id: String,
    pub client_name: String,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
}

#[derive(Serialize)]
pub struct ProjectView {
    pub id: String,
    pub name: String,
}

async fn list(State(state): State<Arc<AppState>>) -> Result<Json<Vec<GrantView>>, ApiError> {
    let grants = state.auth.grants().await.map_err(auth_error)?;
    let mut out = Vec::new();
    for g in grants {
        out.push(view(&state, g).await?);
    }
    Ok(Json(out))
}

async fn create(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(r): Json<CreateGrant>,
) -> Result<Json<CreatedGrant>, ApiError> {
    if state.auth.client(&r.client_id).await.map_err(auth_error)?.is_none() {
        let name = r.client_name.clone().unwrap_or_else(|| r.client_id.clone());
        state
            .auth
            .register_client(&r.client_id, &name, &[])
            .await
            .map_err(auth_error)?;
    }
    let projects = match &r.projects {
        None => None,
        Some(names) => {
            let known = state.memory.projects().await.map_err(internal)?;
            let mut ids = Vec::new();
            for name in names {
                let id = known
                    .iter()
                    .find(|(_, n)| n.eq_ignore_ascii_case(name.trim()))
                    .map(|(id, _)| *id)
                    .ok_or_else(|| (StatusCode::UNPROCESSABLE_ENTITY, format!("no project named {name}")))?;
                ids.push(id);
            }
            Some(ids)
        }
    };
    let ceiling = match r.ceiling.as_deref() {
        Some(c) => parse_sensitivity(c)
            .ok_or_else(|| (StatusCode::UNPROCESSABLE_ENTITY, format!("unknown sensitivity {c}")))?,
        None => r.profile.default_ceiling(),
    };
    let days = r.expires_in_days.unwrap_or(orbit_auth::grant::DEFAULT_GRANT_DAYS);
    let spec = GrantSpec {
        profile: r.profile,
        scopes: r.profile.scopes(),
        projects,
        include_general: r.include_general.unwrap_or(true),
        ceiling,
        expires_at: Utc::now() + Duration::days(days),
    };
    let endpoint = state.endpoint(&headers);
    let grant = state.auth.create_grant(&r.client_id, &spec).await.map_err(auth_error)?;
    let token = state
        .auth
        .issue_static_token(grant.grant_id, &endpoint.resource)
        .await
        .map_err(auth_error)?;
    Ok(Json(CreatedGrant {
        grant: view(&state, grant).await?,
        token,
        resource: endpoint.resource,
    }))
}

async fn revoke(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = parse_grant_id(&id).ok_or((StatusCode::NOT_FOUND, "no such grant".to_string()))?;
    let revoked = state.auth.revoke_grant(id).await.map_err(auth_error)?;
    Ok(Json(serde_json::json!({ "revoked": revoked })))
}

async fn clients(State(state): State<Arc<AppState>>) -> Result<Json<Vec<Client>>, ApiError> {
    state.auth.clients().await.map(Json).map_err(auth_error)
}

async fn register(State(state): State<Arc<AppState>>, Json(r): Json<RegisterClient>) -> Result<Json<Client>, ApiError> {
    state
        .auth
        .register_client(&r.client_id, &r.client_name, &r.redirect_uris)
        .await
        .map(Json)
        .map_err(auth_error)
}

async fn projects(State(state): State<Arc<AppState>>) -> Result<Json<Vec<ProjectView>>, ApiError> {
    let projects = state.memory.projects().await.map_err(internal)?;
    Ok(Json(
        projects
            .into_iter()
            .map(|(id, name)| ProjectView {
                id: id.to_string(),
                name,
            })
            .collect(),
    ))
}

async fn view(state: &AppState, g: Grant) -> Result<GrantView, ApiError> {
    let projects = match &g.projects {
        None => None,
        Some(ids) => {
            let known = state.memory.projects().await.map_err(internal)?;
            Some(
                ids.iter()
                    .map(|id| {
                        known
                            .iter()
                            .find(|(p, _)| p == id)
                            .map(|(_, n)| n.clone())
                            .unwrap_or_else(|| id.to_string())
                    })
                    .collect(),
            )
        }
    };
    Ok(GrantView {
        id: g.public_id(),
        active: g.is_active(Utc::now()),
        client_id: g.client_id,
        profile: g.profile,
        scopes: g.scopes.to_strings(),
        projects,
        include_general: g.include_general,
        ceiling: g.ceiling.as_str().into(),
        created_at: g.created_at,
        expires_at: g.expires_at,
        revoked_at: g.revoked_at,
    })
}

fn auth_error(e: AuthError) -> ApiError {
    match e {
        AuthError::Database(e) => internal(e),
        other => (StatusCode::UNPROCESSABLE_ENTITY, other.to_string()),
    }
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "request failed");
    (StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string())
}
