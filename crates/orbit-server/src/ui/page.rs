//! One document builder for every page: escaping, linked assets and security headers.
//!
//! A page is either script-free or names one [`Script`], which loads as a versioned file bound to
//! a per-page nonce. Inline scripts never run, forms may post only to this origin, and pages cannot
//! be framed or cached. OAuth consent also allows navigation to the client's validated callback
//! origin after submitting the form.

use super::{assets, theme::Theme};
use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};

/// The logo and name, linking Home.
pub fn brand() -> String {
    format!(
        "<a class=brand href=\"/ui\"><span class=brand-mark aria-hidden=true>{}</span><span class=brand-name>Orbit</span></a>",
        super::icons::BRAND_SVG
    )
}

/// The script a page runs. Pages without one get no script permission at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Access,
    Activity,
    Agents,
    Chat,
    Home,
    Live,
    Notifications,
    Pad,
    Phone,
}

impl Script {
    fn file(self) -> &'static str {
        match self {
            Self::Access => "access.js",
            Self::Activity => "activity.js",
            Self::Agents => "agents.js",
            Self::Chat => "chat.js",
            Self::Home => "home.js",
            Self::Live => "live.js",
            Self::Notifications => "notifications.js",
            Self::Pad => "pad.js",
            Self::Phone => "phone.js",
        }
    }
}

/// A complete page before its headers are attached.
pub struct Document<'a> {
    status: StatusCode,
    title: &'a str,
    class: &'a str,
    script: Option<Script>,
    callback: Option<&'a reqwest::Url>,
    retry: Option<u32>,
}

impl<'a> Document<'a> {
    pub fn new(status: StatusCode, title: &'a str) -> Self {
        Self {
            status,
            title,
            class: "",
            script: None,
            callback: None,
            retry: None,
        }
    }

    /// CSS classes on `<body>`.
    pub fn class(mut self, class: &'a str) -> Self {
        self.class = class;
        self
    }

    pub fn script(mut self, script: impl Into<Option<Script>>) -> Self {
        self.script = script.into();
        self
    }

    /// Loads the same address again after this many seconds.
    pub(super) fn retry(mut self, seconds: u32) -> Self {
        self.retry = Some(seconds);
        self
    }

    /// Lets the page's form continue to this validated OAuth callback.
    pub(crate) fn callback(mut self, callback: Option<&'a reqwest::Url>) -> Self {
        self.callback = callback;
        self
    }

    pub fn render(self, body: &str) -> Response {
        let (script, script_policy) = match self.script {
            None => (String::new(), String::new()),
            Some(script) => {
                let nonce = orbit_auth::token::generate(orbit_auth::token::Kind::Session);
                (
                    format!(
                        "<script nonce=\"{nonce}\" src=\"{}\"></script>",
                        assets::url(script.file())
                    ),
                    format!(
                        "; script-src 'nonce-{nonce}'; connect-src 'self'{}",
                        if matches!(script, Script::Notifications | Script::Phone) {
                            "; worker-src 'self'"
                        } else {
                            ""
                        }
                    ),
                )
            }
        };
        let class = if self.class.is_empty() {
            String::new()
        } else {
            format!(" class=\"{}\"", esc(self.class))
        };
        let retry = self
            .retry
            .map_or(String::new(), |s| format!("<meta http-equiv=refresh content={s}>"));
        let theme = Theme::current();
        let page = format!(
            "<!doctype html><html lang=en{}><head><meta charset=utf-8>\
             <meta name=viewport content=\"width=device-width,initial-scale=1,viewport-fit=cover\">\
             {}\
             <meta name=apple-mobile-web-app-capable content=yes>\
             <meta name=apple-mobile-web-app-title content=Orbit>\
             <link rel=manifest href=\"/ui/manifest.webmanifest\">\
             <link rel=icon href=\"/ui/icon.svg?v=2\" type=\"image/svg+xml\">\
             <link rel=apple-touch-icon href=\"/ui/icons/touch-180.png?v=2\">\
             {retry}<title>{}</title>\
             <link rel=stylesheet href=\"{}\"></head><body{class}>{body}{script}</body></html>",
            theme.attribute(),
            theme.bars(),
            esc(self.title),
            assets::url("orbit.css"),
        );
        let mut response = (self.status, Html(page)).into_response();
        secure(&mut response);
        let form_action = self
            .callback
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
            .map_or_else(
                || "'self'".into(),
                |url| format!("'self' {}", url.origin().ascii_serialization()),
            );
        let policy = format!(
            "default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self'; font-src 'self'; manifest-src 'self'; form-action {form_action}; frame-ancestors 'none'; base-uri 'none'{script_policy}"
        );
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_str(&policy).expect("valid CSP"),
        );
        response
    }
}

fn secure(response: &mut Response) {
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
}

/// Part of a page, fetched by that page's own script.
pub(super) fn fragment(body: String) -> Response {
    let mut response = Html(body).into_response();
    secure(&mut response);
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; base-uri 'none'"),
    );
    response
}

/// A complete script-free page.
pub fn html(status: StatusCode, title: &str, body: &str) -> Response {
    Document::new(status, title).render(body)
}

/// A page outside the shell with one decision on it: sign-in, pairing, a confirmation.
/// `title` is escaped, `body` is HTML.
pub(crate) fn card(title: &str, body: &str) -> String {
    format!(
        "<main class=auth-shell><div class=auth-card>{brand}<h1>{}</h1>{body}</div></main>",
        esc(title),
        brand = brand(),
    )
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
