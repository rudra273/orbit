//! What makes Orbit an app on a phone: the manifest, its icons, and a page for when the Mac cannot
//! be reached.
//!
//! All of it is public and holds no owner data. The PNG files are drawn from `install/icon.svg` by
//! `make icons`.

use super::{
    assets, icons,
    page::{self, Document},
};
use crate::AppState;
use axum::{
    Router,
    extract::Path,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::sync::{Arc, LazyLock};

pub(super) const OFFLINE: &str = "/ui/offline";
/// How often the offline page looks for Orbit again, in seconds.
const RETRY: u32 = 30;

const PNGS: [(&str, &[u8]); 5] = [
    ("icon-192.png", include_bytes!("install/icon-192.png")),
    ("icon-512.png", include_bytes!("install/icon-512.png")),
    ("maskable-512.png", include_bytes!("install/maskable-512.png")),
    ("touch-180.png", include_bytes!("install/touch-180.png")),
    ("badge-96.png", include_bytes!("install/badge-96.png")),
];

/// The worker part that shows the offline page. Its content changes with the page and the
/// stylesheet, which is how browsers notice a new version.
static WORKER: LazyLock<String> = LazyLock::new(|| {
    let css = assets::url("orbit.css");
    let digest = orbit_core::sha256((format!("{RETRY}") + &offline_body() + &css).as_bytes());
    let version: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "const KEEP = [\"{OFFLINE}\", \"{css}\"], VERSION = \"{version}\";\n{}",
        include_str!("install/offline.js")
    )
});

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/ui/manifest.webmanifest",
            get(async || {
                file(
                    "application/manifest+json; charset=utf-8",
                    "public, max-age=3600",
                    include_str!("install/manifest.webmanifest"),
                )
            }),
        )
        .route(
            "/ui/icon.svg",
            get(async || {
                file(
                    "image/svg+xml; charset=utf-8",
                    "public, max-age=86400",
                    include_str!("install/icon.svg"),
                )
            }),
        )
        .route("/ui/icons/{name}", get(png))
        .route("/ui/worker.js", get(async || worker("")))
        .route(OFFLINE, get(offline))
}

fn file(kind: &'static str, cache: &'static str, body: impl IntoResponse) -> Response {
    let mut response = body.into_response();
    for (name, value) in [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, cache),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn png(Path(name): Path<String>) -> Response {
    match PNGS.iter().find(|(file, _)| *file == name) {
        Some((_, bytes)) => file("image/png", "public, max-age=86400", *bytes),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A service worker that shows the offline page and does whatever `more` adds.
pub(super) fn worker(more: &str) -> Response {
    let mut response = file("text/javascript", "no-cache", format!("{}\n{more}", *WORKER));
    // Home is `/ui`, one level above the folder this file is served from.
    response
        .headers_mut()
        .insert("service-worker-allowed", HeaderValue::from_static("/ui"));
    response
}

fn offline_body() -> String {
    page::card(
        "Can’t reach Orbit",
        &format!(
            "<p>Orbit runs on your Mac, and this device can’t connect to it right now. Check that:</p>\
             <ul class=\"plain offline-checks\">\
               <li>{}<span>this device is online and connected to Tailscale</span></li>\
               <li>{}<span>the Mac is on, awake and online</span></li>\
               <li>{}<span>Orbit is running on the Mac</span></li></ul>\
             <a class=\"button btn-lg btn-block\" href=\"\">Try again</a>\
             <p class=block-note>This page also tries again every {RETRY} seconds. Agent requests are never approved while you can’t answer.</p>",
            icons::PHONE,
            icons::MAC,
            icons::POWER,
        ),
    )
}

async fn offline() -> Response {
    // The retry is part of the page, so a copy kept on a device carries it.
    Document::new(StatusCode::OK, "Can’t reach Orbit")
        .retry(RETRY)
        .render(&offline_body())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_icons_exist_at_the_size_they_claim() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!("install/manifest.webmanifest")).unwrap();
        let mut checked = 0;
        for icon in manifest["icons"].as_array().unwrap() {
            let Some(name) = icon["src"].as_str().unwrap().strip_prefix("/ui/icons/") else {
                continue;
            };
            let (_, bytes) = PNGS.iter().find(|(file, _)| *file == name).expect(name);
            let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
            assert_eq!(
                icon["sizes"].as_str().unwrap(),
                format!("{}x{}", side(16), side(20)),
                "{name}"
            );
            checked += 1;
        }
        assert_eq!(checked, 3);
    }
}
