//! Server-rendered pages: one layout, escaping, and the headers every page carries.
//!
//! No scripts run on any page. The content security policy allows inline styles only, forms
//! may post only to this origin, and pages cannot be framed or cached.

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};

const STYLE: &str = "body{font:15px/1.5 system-ui,sans-serif;max-width:52rem;margin:1.5rem auto;padding:0 1rem;\
color:#1d1d1f;background:#fff}a{color:#0b57d0}h1{font-size:1.4rem}h2{font-size:1.1rem;margin-top:1.6rem}\
fieldset{border:1px solid #ccc;border-radius:6px;margin:1rem 0}.warn{color:#a40000}.ok{color:#176b2c}\
.muted{color:#666}code{background:#f3f3f3;padding:0 .25rem}button{padding:.35rem .9rem;margin-right:.5rem}\
nav{display:flex;gap:1rem;align-items:center;border-bottom:1px solid #ddd;padding-bottom:.6rem;flex-wrap:wrap}\
nav form{margin-left:auto}table{border-collapse:collapse;width:100%}td,th{text-align:left;padding:.3rem .4rem;\
border-bottom:1px solid #eee;vertical-align:top}.tag{display:inline-block;border:1px solid #bbb;border-radius:4px;\
padding:0 .35rem;font-size:.8rem;margin-right:.25rem}.quote{border-left:3px solid #ccc;padding:.3rem .7rem;\
margin:.4rem 0;white-space:pre-wrap;overflow-wrap:anywhere}mark{background:#fff1a8}input[type=text],\
input[type=password],input[type=search],textarea{width:100%;box-sizing:border-box;padding:.35rem;font:inherit}\
@media(prefers-color-scheme:dark){body{background:#1c1c1e;color:#eee}a{color:#8ab4f8}.warn{color:#ff8a80}code{background:#333}.muted{color:#aaa}\
td,th{border-color:#333}nav{border-color:#444}mark{background:#6b5d00;color:#fff}.ok{color:#6fd08c}}";

/// A complete page with Orbit's headers.
pub fn html(status: StatusCode, title: &str, body: &str) -> Response {
    let page = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width,initial-scale=1\"><title>{}</title>\
         <style>{STYLE}</style></head><body>{body}</body></html>",
        esc(title)
    );
    let mut response = (status, Html(page)).into_response();
    let h = response.headers_mut();
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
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
