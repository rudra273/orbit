//! Owner-only database downloads and migration controls.

use super::{checked, esc, failure, internal, layout, signed_in, to_login};
use crate::AppState;
use axum::{
    Router,
    body::Body,
    extract::{RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use chrono::Utc;
use std::sync::Arc;
use tokio_util::io::ReaderStream;

const PATH: &str = "/ui/backups";

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route(PATH, get(index).post(action))
}

async fn index(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let csrf = esc(&session.csrf);
    let (status, action, label, style) = if state.writes.paused() {
        ("Writes paused", "resume", "Resume writes", "button")
    } else {
        ("Writes active", "pause", "Pause writes", "button secondary")
    };
    let download = if let Some(backup) = &state.backup {
        format!(
            "<form method=post><input type=hidden name=csrf value=\"{csrf}\">\
             <button name=action value=download>Download backup</button></form>\
             <p class=muted>Keep this deployment’s tenant ID with the backup <code>{}</code></p>",
            backup.tenant
        )
    } else {
        "<p class=empty>Downloads are unavailable on this instance.</p>".into()
    };
    layout(
        "Backups · Orbit",
        &session,
        &format!(
            "<header class=page-head><p class=eyebrow>Data ownership</p><h1>Backups</h1>\
         <p class=lede>Keep a copy of your brain or move it to a new server.</p></header>\
         <section class=panel><h2>Download your brain</h2>\
         <p class=lede>Download a PostgreSQL backup of your memory, projects, and settings stored in the database. \
         The file contains private data. Store it somewhere secure.</p>{download}</section>\
         <section class=panel><h2>Migration cutover</h2><p><span class=pill>{status}</span></p>\
         <p class=lede>Pause before taking the final backup for a move. Orbit finishes in-flight memory writes and \
         pauses incoming memory changes and indexing. You can still browse and search.</p>\
         <form method=post><input type=hidden name=csrf value=\"{csrf}\">\
         <button class=\"{style}\" name=action value=\"{action}\">{label}</button></form></section>"
        ),
    )
}

async fn action(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, form) = match checked(&state, &headers, &body).await {
        Ok(checked) => checked,
        Err(response) => return *response,
    };
    if !session.fresh {
        return super::security::verify();
    }
    match form.get("action").map(String::as_str) {
        Some("download") => download(&state).await,
        Some(action @ ("pause" | "resume")) => match state.writes.set_paused(action == "pause").await {
            Ok(()) => Redirect::to(PATH).into_response(),
            Err(error) => internal(error),
        },
        _ => failure(StatusCode::BAD_REQUEST, "Unknown backup action."),
    }
}

async fn download(state: &AppState) -> Response {
    let Some(backup) = &state.backup else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Backup downloads are unavailable on this instance.",
        );
    };
    let (file, bytes) = match backup.dump().await {
        Ok(Some(archive)) => archive,
        Ok(None) => return failure(StatusCode::CONFLICT, "A backup is already being prepared."),
        Err(error) => {
            tracing::error!(%error, "backup download failed");
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Orbit could not create a backup. For the local Docker database, start Orbit with make run. For other databases, make pg_dump available on the server.",
            );
        }
    };
    let filename = format!("orbit-{}.dump", Utc::now().format("%Y%m%dT%H%M%SZ"));
    (
        [
            (header::CONTENT_TYPE, String::from("application/octet-stream")),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CONTENT_LENGTH, bytes.to_string()),
            (header::CACHE_CONTROL, String::from("no-store")),
            (header::X_CONTENT_TYPE_OPTIONS, String::from("nosniff")),
        ],
        Body::from_stream(ReaderStream::new(file)),
    )
        .into_response()
}
