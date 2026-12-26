//! Orbit's own UI for the owner ([17 Phase 1](../../../docs/validation/17-roadmap-risks.md)):
//! browse a belief down to its claims and the exact words behind them, correct or confirm it,
//! and work the review queue.
//!
//! Server-rendered HTML inside one [`shell`], with the security headers of [`page`]. Pages that
//! need a script name it; memory pages have none. The owner signs in through [`security`]. What the owner does
//! here is their own word: corrections and confirmations are `user_direct` evidence
//! ([`orbit_memory::Memory::correct_as_owner`]), so a confirmed inference becomes `stated`.

pub mod activity;
pub mod agents;
mod approvals;
mod assets;
mod backups;
pub mod brain;
mod chat;
pub mod clients;
pub(crate) mod components;
mod embeddings;
pub mod first_run;
mod home;
pub(crate) mod icons;
mod install;
mod kit;
pub mod live;
pub mod mac;
pub(crate) mod mac_pair;
mod memory;
mod pad;
pub mod page;
pub mod security;
pub mod session;
mod settings;
mod shell;
pub(crate) mod theme;

use crate::AppState;
use axum::{
    Router,
    extract::{Path, Query, RawForm, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use orbit_auth::token::constant_time_eq;
use page::{esc, html, query};
use session::Session;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .merge(assets::router())
        .merge(install::router())
        .merge(first_run::router())
        .merge(agents::router())
        .merge(security::router())
        .merge(mac::router())
        .merge(activity::router())
        .merge(pad::router())
        .merge(live::router())
        .merge(chat::router())
        .merge(clients::router())
        .merge(backups::router())
        .merge(embeddings::router())
        .merge(home::router())
        .merge(memory::router())
        .merge(settings::router())
        .merge(theme::router())
        .route("/", get(|| async { Redirect::to("/ui") }))
        .route(
            "/ui/login",
            get(security::login_page)
                .post(security::login)
                .layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route("/ui/logout", post(logout))
}

type Form = HashMap<String, String>;

fn form(body: &[u8]) -> Form {
    form_urlencoded::parse(body).into_owned().collect()
}

/// The signed-in session, with its cookie value.
pub(crate) async fn signed_in(state: &AppState, headers: &HeaderMap) -> Option<(String, Session)> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = session::from_header(cookie)?;
    state
        .ui
        .get(value, &state.owner_key)
        .await
        .map(|s| (value.to_string(), s))
}

fn to_login() -> Response {
    Redirect::to("/ui/login").into_response()
}

fn failure(status: StatusCode, message: &str) -> Response {
    html(
        status,
        "Orbit",
        &page::card(
            "That didn’t work",
            &format!(
                "<div class=\"callout danger\">{}</div><a class=\"button btn-lg btn-block\" href=\"/ui\">Back to Orbit</a>",
                esc(message)
            ),
        ),
    )
}

fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "ui request failed");
    failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong. Try again. If it keeps happening, look in Orbit’s log on the Mac.",
    )
}

// --- sign-in ---------------------------------------------------------------------------------

async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    if let Some((_, s)) = signed_in(&state, &headers).await {
        if !s.csrf_ok(form(&body).get("csrf").map(String::as_str).unwrap_or_default()) {
            return failure(
                StatusCode::FORBIDDEN,
                "This page was open too long. Reload it and try again.",
            );
        }
        if let Err(e) = state.ui.end(s.id).await {
            return internal(e);
        }
    }
    with_cookie(to_login(), "", &state, 0)
}

pub(crate) fn with_cookie(mut response: Response, value: &str, state: &AppState, age: i32) -> Response {
    let secure = state.has_https();
    if let Ok(v) = HeaderValue::from_str(&session::set_cookie(value, secure, age)) {
        response.headers_mut().insert(header::SET_COOKIE, v);
    }
    response
}

/// The posted form, once the session and its CSRF token check out.
async fn checked(state: &AppState, headers: &HeaderMap, body: &[u8]) -> Result<(Session, Form), Box<Response>> {
    let Some((_, s)) = signed_in(state, headers).await else {
        return Err(Box::new(to_login()));
    };
    let f = form(body);
    if !s.csrf_ok(f.get("csrf").map(String::as_str).unwrap_or_default()) {
        return Err(Box::new(failure(
            StatusCode::FORBIDDEN,
            "This page was open too long. Reload it and try again.",
        )));
    }
    Ok((s, f))
}
