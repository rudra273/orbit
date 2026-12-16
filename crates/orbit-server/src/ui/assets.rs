//! Static PWA assets (Web App Manifest and vector icon) so adding Orbit to a phone's
//! Home Screen over Tailscale launches cleanly as a standalone app.

use crate::AppState;
use axum::{
    Router,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use std::sync::Arc;

const MANIFEST: &str = r##"{
  "name": "Orbit",
  "short_name": "Orbit",
  "description": "Your private second brain",
  "start_url": "/ui",
  "scope": "/ui",
  "display": "standalone",
  "background_color": "#0e100f",
  "theme_color": "#1b5c42",
  "icons": [
    {
      "src": "/ui/icon.svg",
      "sizes": "any",
      "type": "image/svg+xml",
      "purpose": "any maskable"
    }
  ]
}"##;

const ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">
  <rect width="512" height="512" rx="118" fill="#1b5c42"/>
  <circle cx="256" cy="256" r="56" fill="#ffffff"/>
  <ellipse cx="256" cy="256" rx="176" ry="82" fill="none" stroke="#ffffff" stroke-width="28" transform="rotate(-30 256 256)"/>
  <circle cx="372" cy="170" r="26" fill="#a8ebd0"/>
</svg>"##;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/manifest.webmanifest", get(manifest))
        .route("/ui/icon.svg", get(icon))
}

async fn manifest() -> impl IntoResponse {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/manifest+json; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        MANIFEST,
    )
}

async fn icon() -> impl IntoResponse {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        ICON_SVG,
    )
}
