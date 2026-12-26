//! Server-rendered pages: one layout, escaping, and the headers every page carries.
//!
//! Chat and authentication allow one nonce-bound script and same-origin requests. The content
//! security policy allows inline styles only, forms may post to this origin, and pages cannot
//! be framed or cached. OAuth consent also allows navigation to the client's validated callback
//! origin after submitting the form.

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};

const STYLE: &str = concat!(
    include_str!("styles/tokens.css"),
    "\n",
    include_str!("styles/base.css"),
    "\n",
    include_str!("styles/shell.css"),
    "\n",
    include_str!("styles/components.css"),
    "\n",
    include_str!("styles/pages.css"),
    "\n",
    include_str!("styles/brain.css"),
);

pub const BRAND: &str = concat!(
    "<a class=brand href=\"/ui\"><span class=brand-mark aria-hidden=true>",
    "<svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">",
    "<circle cx=\"12\" cy=\"12\" r=\"3.2\" fill=\"currentColor\" stroke=\"none\" />",
    "<ellipse cx=\"12\" cy=\"12\" rx=\"9.5\" ry=\"4.4\" transform=\"rotate(-30 12 12)\" />",
    "<circle cx=\"18.2\" cy=\"7.4\" r=\"1.5\" fill=\"currentColor\" stroke=\"none\" /></svg>",
    "</span>Orbit</a>"
);

/// A complete page with Orbit's headers.
pub fn html(status: StatusCode, title: &str, body: &str) -> Response {
    html_full(status, title, "", body, None)
}

/// A complete page with an optional `<body>` CSS class (e.g. `is-chat`, `is-wide`).
pub fn html_class(status: StatusCode, title: &str, body_class: &str, body: &str) -> Response {
    html_full(status, title, body_class, body, None)
}

pub(crate) fn html_with_callback(
    status: StatusCode,
    title: &str,
    body: &str,
    callback: Option<&reqwest::Url>,
) -> Response {
    html_full(status, title, "", body, callback)
}

fn html_full(
    status: StatusCode,
    title: &str,
    body_class: &str,
    body: &str,
    callback: Option<&reqwest::Url>,
) -> Response {
    let (script, extra) = if matches!(
        title,
        "Prompt Pad"
            | "Activity"
            | "Orbit Live"
            | "Agents"
            | "Chat"
            | "Security"
            | "Sign in to Orbit"
            | "Pair device"
            | "Set up Orbit"
    ) {
        let nonce = orbit_auth::token::generate(orbit_auth::token::Kind::Session);
        (
            format!(
                "<script nonce=\"{nonce}\">{}</script>",
                if title == "Activity" {
                    include_str!("activity.js")
                } else if title == "Prompt Pad" {
                    include_str!("pad.js")
                } else if title == "Orbit Live" {
                    include_str!("live/control.js")
                } else if title == "Agents" {
                    concat!(
                        include_str!("agents/workspace.js"),
                        "\n",
                        include_str!("agents/live.js"),
                        "\n",
                        include_str!("agents/notifications.js")
                    )
                } else if title == "Chat" {
                    include_str!("chat/live.js")
                } else {
                    include_str!("security/access.js")
                }
            ),
            format!(
                "; script-src 'nonce-{nonce}'; connect-src 'self'{}",
                if title == "Agents" { "; worker-src 'self'" } else { "" }
            ),
        )
    } else {
        (String::new(), String::new())
    };
    let class_attr = if body_class.is_empty() {
        String::new()
    } else {
        format!(" class=\"{}\"", esc(body_class))
    };
    let page = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\
         <meta name=theme-color content=\"#f7f7f4\" media=\"(prefers-color-scheme: light)\">\
         <meta name=theme-color content=\"#0e100f\" media=\"(prefers-color-scheme: dark)\">\
         <meta name=apple-mobile-web-app-capable content=yes>\
         <meta name=apple-mobile-web-app-title content=Orbit>\
         <link rel=manifest href=\"/ui/manifest.webmanifest\">\
         <link rel=icon href=\"/ui/icon.svg\" type=\"image/svg+xml\">\
         <link rel=apple-touch-icon href=\"/ui/icon.svg\">\
         <title>{}</title>\
         <style>{STYLE}</style></head><body{class_attr}>{body}{script}</body></html>",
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
        "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; manifest-src 'self'; form-action {form_action}; frame-ancestors 'none'; base-uri 'none'{extra}"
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
