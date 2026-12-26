//! Owner-only database downloads and migration controls.

use super::{checked, esc, failure, icons, internal, shell::Screen, signed_in, to_login};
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
    let paused = state.writes.paused();
    let (status, class, action, label) = if paused {
        ("Changes paused", "tag warn", "resume", "Resume changes")
    } else {
        ("Changes allowed", "tag ok", "pause", "Pause changes")
    };
    let download = if let Some(backup) = &state.backup {
        format!(
            "<form method=post><input type=hidden name=csrf value=\"{csrf}\">\
             <button name=action value=download>{}<span>Download backup</span></button></form>\
             <p class=block-note>To restore it you also need this ID, so keep them together: <code>{}</code></p>",
            icons::BACKUPS,
            backup.tenant
        )
    } else {
        "<p class=empty>This Orbit isn’t set up to make backups. Start it with <code>make run</code> to turn them on.</p>".into()
    };
    Screen::setting("Backups")
        .render(
            &state,
            &format!(
                "<header class=page-head><h1>Backups</h1></header><div class=narrow>\
                 <section class=\"block card\"><h2>Download your brain</h2>\
                 <p>One file with your memories, projects, chats and settings. It is private and not encrypted, so store it somewhere safe.</p>\
                 {download}</section>\
                 <section class=\"block card\"><div class=card-head><h2>Moving to another server</h2><span class=\"{class}\">{status}</span></div>\
                 <p>Pause changes before the last backup, so nothing is added after it. You can still browse and search while paused.</p>\
                 <form method=post><input type=hidden name=csrf value=\"{csrf}\">\
                 <button class=btn-tonal name=action value=\"{action}\">{label}</button></form></section></div>",
            ),
        )
        .await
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
            "This Orbit isn’t set up to make backups. Start it with make run to turn them on.",
        );
    };
    let (file, bytes) = match backup.dump().await {
        Ok(Some(archive)) => archive,
        Ok(None) => return failure(StatusCode::CONFLICT, "A backup is already being prepared."),
        Err(error) => {
            tracing::error!(%error, "backup download failed");
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Orbit could not create a backup. If you use the built-in Docker database, start Orbit with make run. With your own database, install pg_dump on the server.",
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
