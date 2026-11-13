//! REST routes, and where MCP is mounted.

use crate::{
    AppState,
    auth::require_token,
    config::Config,
    mcp,
    memory_api::{
        self, ConsolidateNextRequest, ConsolidateNextResult, ConsolidateSubmitRequest, ConsolidateSubmitResult,
        ContextRequest, ContextResult, Done, ExtractNextRequest, ExtractNextResult, ExtractSubmitRequest,
        IntentionCloseRequest, ProjectRequest, ProjectResult, TimelineRequest, TimelineResult,
    },
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    middleware,
    routing::{get, post},
};
use orbit_ledger::{IncomingEvent, SourceSpec, admit};
use orbit_memory::{
    Checkpoint, CheckpointRequest, CorrectRequest, CorrectResult, IntendRequest, IntentionItem, MemoryError,
    RememberRequest, RememberResult, TaskResult,
};
use orbit_recall::{ExactRequest, ExactResult, SearchRequest, SearchResult};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Ingest batches can carry many conversation turns.
const INGEST_BODY_LIMIT: usize = 32 * 1024 * 1024;

type ApiError = (StatusCode, String);

pub fn router(state: Arc<AppState>, config: &Config) -> Router {
    let api = Router::new()
        .route(
            "/v1/ingest/events",
            post(ingest).layer(DefaultBodyLimit::max(INGEST_BODY_LIMIT)),
        )
        .route("/v1/recall", post(recall))
        .route("/v1/recall/exact", post(exact))
        .route("/v1/context", post(context))
        .route("/v1/project", post(project))
        .route("/v1/checkpoint", post(checkpoint))
        .route("/v1/intend", post(intend))
        .route("/v1/intention/close", post(intention_close))
        .route("/v1/timeline", post(timeline))
        .route("/v1/remember", post(remember))
        .route("/v1/correct", post(correct))
        .route("/v1/extract/next", post(extract_next))
        .route("/v1/consolidate/next", post(consolidate_next))
        .route("/v1/consolidate/submit", post(consolidate_submit))
        .route("/v1/extract/submit", post(extract_submit))
        .nest_service("/mcp", mcp::service(state.clone(), config))
        .layer(middleware::from_fn_with_state(state.clone(), require_token))
        .with_state(state);
    Router::new().route("/healthz", get(|| async { "ok" })).merge(api)
}

#[derive(Deserialize)]
struct IngestRequest {
    source: SourceSpec,
    events: Vec<IncomingEvent>,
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
    let source_id = state.ledger.upsert_source(&request.source).await.map_err(internal)?;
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
        .complete_task(&request.task_id, client, &request.claims)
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
