//! Server-rendered pages: one layout, escaping, and the headers every page carries.
//!
//! Chat and authentication allow one nonce-bound script and same-origin requests. The content security policy allows inline styles only, forms
//! may post to this origin, and pages cannot be framed or cached. OAuth consent also allows
//! navigation to the client's validated callback origin after submitting the form.

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};

const STYLE: &str = include_str!("style.css");
pub const BRAND: &str = "<a class=brand href=\"/ui\"><span class=brand-mark aria-hidden=true></span>Orbit</a>";
pub const ORBIT_ART: &str = "<div class=orbit-art aria-hidden=true><i></i><i></i><i></i><i></i></div>";

/// A complete page with Orbit's headers.
pub fn html(status: StatusCode, title: &str, body: &str) -> Response {
    html_with_callback(status, title, body, None)
}

pub(crate) fn html_with_callback(
    status: StatusCode,
    title: &str,
    body: &str,
    callback: Option<&reqwest::Url>,
) -> Response {
    let (script, extra) = if matches!(
        title,
        "Chat" | "Security" | "Sign in to Orbit" | "Pair device" | "Set up Orbit"
    ) {
        let nonce = orbit_auth::token::generate(orbit_auth::token::Kind::Session);
        (
            format!(
                "<script nonce=\"{nonce}\">{}</script>",
                if title == "Chat" {
                    include_str!("chat/live.js")
                } else {
                    include_str!("security/access.js")
                }
            ),
            format!("; script-src 'nonce-{nonce}'; connect-src 'self'"),
        )
    } else {
        (String::new(), String::new())
    };
    let page = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width,initial-scale=1\"><title>{}</title>\
         <style>{STYLE}</style></head><body>{body}{script}</body></html>",
        esc(title)
    );
    let mut response = (status, Html(page)).into_response();
    let h = response.headers_mut();
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    let form_action = callback
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .map_or_else(
            || "'self'".into(),
            |url| format!("'self' {}", url.origin().ascii_serialization()),
        );
    let policy = format!(
        "default-src 'none'; style-src 'unsafe-inline'; form-action {form_action}; frame-ancestors 'none'; base-uri 'none'{extra}"
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&policy).expect("valid CSP"),
    );
    response
}

/// HTML-escapes text for element content and quoted attributes.
pub fn esc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            '\'' => "&#39;".into(),
            c => c.to_string(),
        })
        .collect()
}

/// Percent-encodes a query value.
pub fn query(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}
