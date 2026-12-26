//! The router: REST for the owner, MCP for clients, and the OAuth endpoints between them.
//!
//! - `/healthz`, `/.well-known/*`, `/oauth/*`: no authentication (the consent page asks for the
//!   owner key itself).
//! - `/ui/*`: the owner's pages, behind a session started with the owner key (see `ui`).
//! - `/v1/*`: the owner key. Memory routes run as the owner; grant routes are in `grants_api`.
//! - `/mcp`: a client token under a grant (see `auth`).

use crate::{
    AppState,
    auth::{require_client, require_owner},
    grants_api, mcp, oauth, writes,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use orbit_ledger::{IncomingEvent, SourceSpec, admit};
use orbit_memory::{
    Checkpoint, CheckpointRequest, CorrectRequest, CorrectResult, IntendRequest, IntentionItem, MemoryError,
    ProjectHints, RememberRequest, RememberResult, TaskResult,
    api::{
        self as memory_api, ConsolidateNextRequest, ConsolidateNextResult, ConsolidateSubmitRequest,
        ConsolidateSubmitResult, ContextRequest, ContextResult, Done, ExtractNextRequest, ExtractNextResult,
        ExtractSubmitRequest, IntentionCloseRequest, ProjectAction, ProjectRequest, ProjectResult, TimelineRequest,
        TimelineResult,
    },
};
use orbit_recall::{ExactRequest, ExactResult, SearchRequest, SearchResult};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Ingest batches can carry many conversation turns.
const INGEST_BODY_LIMIT: usize = 32 * 1024 * 1024;

type ApiError = (StatusCode, String);

pub fn router(state: Arc<AppState>, allowed_hosts: Vec<String>) -> Router {
    let mcp = Router::new()
        .nest_service("/mcp", mcp::service(state.clone(), allowed_hosts))
        .layer(middleware::from_fn_with_state(state.clone(), require_client));
    let memory_writes = Router::new()
        .route(
            "/v1/ingest/events",
            post(ingest).layer(DefaultBodyLimit::max(INGEST_BODY_LIMIT)),
        )
        .route("/v1/checkpoint", post(checkpoint))
        .route("/v1/intend", post(intend))
        .route("/v1/intention/close", post(intention_close))
        .route("/v1/remember", post(remember))
        .route("/v1/correct", post(correct))
        .route("/v1/extract/next", post(extract_next))
        .route("/v1/consolidate/next", post(consolidate_next))
        .route("/v1/consolidate/submit", post(consolidate_submit))
        .route("/v1/extract/submit", post(extract_submit))
        .route_layer(middleware::from_fn_with_state(state.clone(), memory_write));
    let rest = Router::new()
        .route("/v1/ui/pair", post(crate::ui::mac_pair::issue_workspace))
        .route("/v1/mac/pair", post(crate::ui::mac_pair::issue))
        .route("/v1/recall", post(recall))
        .route("/v1/recall/exact", post(exact))
        .route("/v1/context", post(context))
        .route("/v1/project", post(project))
        .route("/v1/timeline", post(timeline))
        .merge(memory_writes)
        .merge(grants_api::router())
        .layer(middleware::from_fn_with_state(state.clone(), require_owner));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(oauth::router())
        .merge(crate::ui::router())
        .layer(middleware::from_fn(crate::ui::theme::remember))
        .merge(rest)
        .with_state(state)
        .merge(mcp)
        .layer(middleware::from_fn(browser_boundary))
}

async fn memory_write(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let Some(_permit) = state.writes.enter().await else {
        return writes::rejected();
    };
    next.run(request).await
}

#[derive(Deserialize)]
struct IngestRequest {
    source: SourceSpec,
    events: Vec<IncomingEvent>,
    /// The project the conversation belongs to. Without it, the folder in `source.meta.cwd`
    /// is looked up among project bindings; an unbound folder leaves it general.
    #[serde(default)]
    project: Option<ProjectHints>,
}

#[derive(Serialize)]
struct IngestResult {
    evidence_id: String,
    duplicate: bool,
}

async fn ingest(
    State(state): State<Arc<AppState>>,
    Json(request): Json<IngestRequest>,
) -> Result<Json<Vec<IngestResult>>, ApiError> {
    // Admit everything first, so one bad event rejects the batch before anything is written.
    let admitted = request
        .events
        .into_iter()
        .map(admit)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    let mut hints = request.project.unwrap_or_default();
    if hints.folder.is_none() {
        hints.folder = request
            .source
            .meta
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(String::from);
    }
    let project = state
        .memory
        .resolve_project(&hints)
        .await
        .map_err(memory_error)?
        .map(|(id, _)| id);
    let source_id = state
        .ledger
        .upsert_source_in(&request.source, project)
        .await
        .map_err(internal)?;
    let appended = state
        .ledger
        .append_batch(source_id, &admitted)
        .await
        .map_err(internal)?;
    Ok(Json(
        appended
            .into_iter()
            .map(|a| IngestResult {
                evidence_id: a.evidence_id.to_string(),
                duplicate: a.duplicate,
            })
            .collect(),
    ))
}

async fn recall(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SearchRequest>,
) -> Result<Json<SearchResult>, ApiError> {
    state.recall.search(&request).await.map(Json).map_err(internal)
}

async fn exact(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ExactRequest>,
) -> Result<Json<ExactResult>, ApiError> {
    state.recall.exact(&request).await.map(Json).map_err(internal)
}

async fn context(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ContextRequest>,
) -> Result<Json<ContextResult>, ApiError> {
    memory_api::context(&state.memory, &request)
        .await
        .map(Json)
        .map_err(memory_error)
}

async fn intend(
    State(state): State<Arc<AppState>>,
    Json(request): Json<IntendRequest>,
) -> Result<Json<IntentionItem>, ApiError> {
    state.memory.intend(&request).await.map(Json).map_err(memory_error)
}

async fn intention_close(
    State(state): State<Arc<AppState>>,
    Json(request): Json<IntentionCloseRequest>,
) -> Result<Json<Done>, ApiError> {
    state
        .memory
        .close_intention(&request.intention_id, request.status)
        .await
        .map_err(memory_error)?;
    Ok(Json(Done { ok: true }))
}

async fn checkpoint(
    State(state): State<Arc<AppState>>,
    Json(request): Json<CheckpointRequest>,
) -> Result<Json<Checkpoint>, ApiError> {
    state.memory.checkpoint(&request).await.map(Json).map_err(memory_error)
}

async fn project(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ProjectRequest>,
) -> Result<Json<ProjectResult>, ApiError> {
    let _permit = if matches!(request.action, ProjectAction::Bind) {
        Some(
            state
                .writes
                .enter()
                .await
                .ok_or_else(|| (StatusCode::SERVICE_UNAVAILABLE, writes::PAUSED_MESSAGE.into()))?,
        )
    } else {
        None
    };
    memory_api::project(&state.memory, &request)
        .await
        .map(Json)
        .map_err(memory_error)
}

async fn timeline(
    State(state): State<Arc<AppState>>,
    Json(request): Json<TimelineRequest>,
) -> Result<Json<TimelineResult>, ApiError> {
    memory_api::timeline(&state.memory, &request)
        .await
        .map(Json)
        .map_err(memory_error)
}

async fn remember(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RememberRequest>,
) -> Result<Json<RememberResult>, ApiError> {
    state.memory.remember(&request).await.map(Json).map_err(memory_error)
}

async fn correct(
    State(state): State<Arc<AppState>>,
    Json(request): Json<CorrectRequest>,
) -> Result<Json<CorrectResult>, ApiError> {
    state.memory.correct(&request).await.map(Json).map_err(memory_error)
}

async fn consolidate_next(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ConsolidateNextRequest>,
) -> Result<Json<ConsolidateNextResult>, ApiError> {
    let client = request.client.as_deref().unwrap_or("rest-client");
    let task = state.memory.next_consolidation(client).await.map_err(memory_error)?;
    Ok(Json(ConsolidateNextResult { task }))
}

async fn consolidate_submit(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ConsolidateSubmitRequest>,
) -> Result<Json<ConsolidateSubmitResult>, ApiError> {
    let client = request.client.as_deref().unwrap_or("rest-client");
    let outcomes = state
        .memory
        .complete_consolidation(&request.task_id, client, &request.judgments)
        .await
        .map_err(memory_error)?;
    Ok(Json(ConsolidateSubmitResult { outcomes }))
}

async fn extract_next(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ExtractNextRequest>,
) -> Result<Json<ExtractNextResult>, ApiError> {
    memory_api::next(&state.memory, &request)
        .await
        .map(Json)
        .map_err(memory_error)
}

async fn extract_submit(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ExtractSubmitRequest>,
) -> Result<Json<TaskResult>, ApiError> {
    let client = request.client.as_deref().unwrap_or("rest-client");
    state
        .memory
        .complete_task(&request.task_id, client, &request.claims, &request.topic_changes)
        .await
        .map(Json)
        .map_err(memory_error)
}

/// Invalid input is the caller's to fix (422, with the reason); anything else is internal.
fn memory_error(error: MemoryError) -> ApiError {
    match error {
        MemoryError::Invalid(message) => (StatusCode::UNPROCESSABLE_ENTITY, message),
        other => internal(other),
    }
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "request failed");
    (StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string())
}

// Only a direct loopback connection may use recovery. A proxy must also
// preserve the public host or set forwarding headers (as Tailscale does).
async fn browser_boundary(mut req: Request, next: Next) -> Response {
    use axum::extract::ConnectInfo;
    use axum::http::{HeaderValue, Method};
    use axum::response::IntoResponse;
    let path = req.uri().path();
    if (path.starts_with("/ui") || path == "/oauth/authorize")
        && req.method() == Method::POST
        && req
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|v| v != "same-origin" && v != "none")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|addr| !addr.0.ip().is_loopback())
    {
        req.headers_mut()
            .insert("x-orbit-remote", HeaderValue::from_static("1"));
    }
    next.run(req).await
}
