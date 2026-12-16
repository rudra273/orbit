//! Pairing scope is set by the authenticated issuer. Existing My Mac codes
//! and cookies never grant access to the workspace.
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

struct Code {
    value: String,
    expires: Instant,
    workspace: bool,
}

#[derive(Default)]
pub struct Pairing {
    code: Mutex<Option<Code>>,
    phones: Sessions,
}

pub(crate) async fn issue(State(s): State<Arc<AppState>>) -> Response {
    create(&s, false)
}

pub(crate) async fn issue_workspace(State(s): State<Arc<AppState>>) -> Response {
    create(&s, true)
}

fn create(s: &AppState, workspace: bool) -> Response {
    if !s.has_https() {
        return (StatusCode::CONFLICT, "Phone pairing requires an HTTPS origin.").into_response();
    }
    let code = Uuid::new_v4().simple().to_string()[..12].to_owned();
    *s.mac.pairing.code.lock().unwrap() = Some(Code {
        value: code.clone(),
        expires: Instant::now() + Duration::from_secs(300),
        workspace,
    });
    ([(header::CACHE_CONTROL, "no-store")], code).into_response()
}

pub(super) async fn prompt() -> Response {
    page::html(
        StatusCode::OK,
        "Pair phone",
        &format!(
            "<main class=auth-shell><div class=auth-card>\
             <div class=auth-card-brand>{}<span class=pill>Tailscale pairing</span></div>\
             <h1>Connect to Orbit</h1>\
             <p class=muted>In <strong>Security</strong> on your Mac, choose <strong>Pair device</strong> and scan the QR with your camera — or enter a temporary code from Terminal.</p>\
             <div class=callout>A workspace code grants this browser full owner access for 12 hours, including chats, memory, backups, and settings.</div>\
             <form class=form-stack method=post>\
               <div class=field><label for=pair-code>Pairing code from your Mac</label>\
               <input id=pair-code class=mono name=code required autocomplete=one-time-code autocapitalize=none placeholder=\"xxxx-xxxx-xxxx\" maxlength=14></div>\
               <button class=\"btn-lg btn-block\">Connect phone</button>\
             </form>\
             <p class=muted style=\"font-size:.82rem;margin-top:.85rem\">Run <code>make mobile-pair</code> on your Mac to generate a fresh code.</p>\
             <div class=auth-footer><a href='/ui/login'>Owner sign-in</a></div>\
             </div></main>",
            page::BRAND
        ),
    )
}

pub(super) async fn redeem(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let fields = form(&body);
    let submitted = fields
        .get("code")
        .map(|s| s.trim().replace('-', "").to_ascii_lowercase())
        .unwrap_or_default();
    let code = {
        let mut pending = s.mac.pairing.code.lock().unwrap();
        if !pending.as_ref().is_some_and(|code| {
            Instant::now() < code.expires && constant_time_eq(code.value.as_bytes(), submitted.as_bytes())
        }) {
            return failure(
                StatusCode::FORBIDDEN,
                "Invalid or expired pairing code. Open the pairing page and try again.",
            );
        }
        pending.take().unwrap()
    };
    if code.workspace {
        if let Some((value, _)) = phone(&s, &headers) {
            s.mac.pairing.phones.end(&value);
        }
        let mut response = super::security::start(
            &s,
            &headers,
            false,
            "Pairing code",
            None,
            Redirect::to("/ui").into_response(),
        )
        .await;
        response
            .headers_mut()
            .append(header::SET_COOKIE, axum::http::HeaderValue::from_static(CLEAR_PHONE));
        return response;
    }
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

const CLEAR_PHONE: &str = "orbit_phone=; Path=/ui/mac; HttpOnly; Secure; SameSite=Strict; Max-Age=0";

pub(super) async fn disconnect(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    if let Some((value, session)) = phone(&s, &headers) {
        if !form(&body).get("csrf").is_some_and(|v| session.csrf_ok(v)) {
            return failure(StatusCode::FORBIDDEN, "Refresh My Mac and try again.");
        }
        s.mac.pairing.phones.end(&value);
    }
    ([(header::SET_COOKIE, CLEAR_PHONE)], Redirect::to("/ui/mac/pair")).into_response()
}
