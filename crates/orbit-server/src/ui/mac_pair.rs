//! Pair a phone to the My Mac page. Phone sessions live in a separate store from owner sessions.
use super::{
    failure, form, page,
    session::{LIFETIME, Session, Sessions},
};
use crate::AppState;
use axum::{
    extract::{RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use orbit_auth::token::constant_time_eq;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Default)]
pub struct Pairing {
    code: Mutex<Option<(String, Instant)>>,
    phones: Sessions,
}

pub(crate) async fn issue(State(s): State<Arc<AppState>>) -> Response {
    if !s.issuer.starts_with("https://") {
        return (StatusCode::CONFLICT, "Phone pairing requires an HTTPS origin.").into_response();
    }
    let code = Uuid::new_v4().simple().to_string()[..12].to_owned();
    *s.mac.pairing.code.lock().unwrap() = Some((code.clone(), Instant::now() + Duration::from_secs(300)));
    ([(header::CACHE_CONTROL, "no-store")], code).into_response()
}

pub(super) async fn prompt() -> Response {
    page::html(
        StatusCode::OK,
        "Pair phone",
        "<main class=standalone><h1>Connect to My Mac</h1><form method=post><label>Pairing code from your Mac <input name=code required autocomplete=one-time-code autocapitalize=none maxlength=14></label><button>Connect phone</button></form><p>Run <code>make mobile-pair</code> on your Mac for a new code.</p><p><a href='/ui/login'>Owner sign-in</a></p></main>",
    )
}

pub(super) async fn redeem(State(s): State<Arc<AppState>>, RawForm(body): RawForm) -> Response {
    let fields = form(&body);
    let submitted = fields
        .get("code")
        .map(|s| s.trim().replace('-', "").to_ascii_lowercase())
        .unwrap_or_default();
    let mut pending = s.mac.pairing.code.lock().unwrap();
    if !pending
        .as_ref()
        .is_some_and(|(key, expiry)| Instant::now() < *expiry && constant_time_eq(key.as_bytes(), submitted.as_bytes()))
    {
        return failure(
            StatusCode::FORBIDDEN,
            "Invalid or expired pairing code. Open the pairing page and try again.",
        );
    }
    pending.take();
    let value = s.mac.pairing.phones.start();
    let cookie = format!(
        "orbit_phone={value}; Path=/ui/mac; HttpOnly; Secure; SameSite=Strict; Max-Age={}",
        LIFETIME.as_secs()
    );
    ([(header::SET_COOKIE, cookie)], Redirect::to("/ui/mac")).into_response()
}

pub(super) fn phone(s: &AppState, headers: &HeaderMap) -> Option<(String, Session)> {
    let value = headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|p| p.trim().strip_prefix("orbit_phone="))?;
    Some((value.to_owned(), s.mac.pairing.phones.get(value)?))
}

pub(super) async fn disconnect(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    if let Some((value, session)) = phone(&s, &headers) {
        if !form(&body).get("csrf").is_some_and(|v| session.csrf_ok(v)) {
            return failure(StatusCode::FORBIDDEN, "Refresh My Mac and try again.");
        }
        s.mac.pairing.phones.end(&value);
    }
    (
        [(
            header::SET_COOKIE,
            "orbit_phone=; Path=/ui/mac; HttpOnly; Secure; SameSite=Strict; Max-Age=0",
        )],
        Redirect::to("/ui/mac/pair"),
    )
        .into_response()
}
